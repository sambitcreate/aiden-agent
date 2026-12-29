//! End-to-end desktop test: an MCP stdio fixture server (`aiden-mcp-stdio-fixture`) never starts
//! at launch or listing, answers `mcp:status` on demand, and its `echo` tool reaches a real
//! desktop turn answered by the loopback fake provider.

use std::path::{Path, PathBuf};
use std::process::Command;

use aiden_desktop::view::COMPOSER_INPUT_KEY;
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options};
use aiden_fake_provider::{ScriptedCall, ToolScenario};
use aiden_json::{Object, Value};
use aiden_mcp::approvals::McpStdioApprovalStore;
use aiden_mcp::server::{McpServer, McpTransport};

mod helper_tools;

fn fixture_bin() -> PathBuf {
    let exe = std::env::current_exe().expect("current_exe");
    let profile_dir = exe
        .ancestors()
        .find(|dir| dir.file_name().is_some_and(|name| name == "debug" || name == "release"))
        .expect("cargo profile dir");
    let candidate = profile_dir.join("aiden-mcp-stdio-fixture");
    // Always (re)build: a binary left from an older checkout would not answer the newer flags.
    let target_dir = profile_dir.parent().expect("target dir");
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml");
    let status = Command::new("cargo")
        .arg("build")
        .arg("--locked")
        .arg("--manifest-path")
        .arg(&manifest)
        .arg("-p")
        .arg("aiden-mcp")
        .arg("--bin")
        .arg("aiden-mcp-stdio-fixture")
        .env("CARGO_TARGET_DIR", target_dir)
        .status()
        .expect("build aiden-mcp-stdio-fixture");
    assert!(status.success(), "cargo build aiden-mcp-stdio-fixture failed");
    assert!(candidate.is_file(), "expected fixture binary at {}", candidate.display());
    candidate
}

/// Saves the connector `Silent`, whose program runs and never says anything, and approves it.
pub(crate) fn add_silent_server(app: &AppHarness) {
    approve_and_save(
        app,
        &McpServer {
            id: "mcp-silent".to_owned(),
            name: "Silent".to_owned(),
            transport: McpTransport::Stdio,
            command: Some("/bin/sleep".to_owned()),
            args: vec!["600".to_owned()],
            enabled: true,
            exposure: aiden_mcp::exposure::McpExposure::Direct,
            ..McpServer::default()
        },
    );
}

/// Saves the fixture as the connector `mcp-fixture` and approves its launch on this device.
pub(crate) fn add_fixture_server(app: &AppHarness, args: &[&str]) {
    // "Always visible" (`exposure: direct`): the workspace chat runs in the codemode lane, where an
    // Auto server's tools are deferred behind codemode / tool_search (covered by
    // `codemode_turn.rs`); a direct server's tool is declared to the provider at turn start.
    let server = McpServer {
        id: "mcp-fixture".to_owned(),
        name: "Fixture".to_owned(),
        transport: McpTransport::Stdio,
        command: Some(fixture_bin().to_string_lossy().into_owned()),
        args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        enabled: true,
        exposure: aiden_mcp::exposure::McpExposure::Direct,
        ..McpServer::default()
    };
    approve_and_save(app, &server);
}

/// Saves `server` as the only connector and approves its launch on this device.
fn approve_and_save(app: &AppHarness, server: &McpServer) {
    let approvals_path = app.state().paths.user_data.join("mcp-stdio-approvals.json");
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");
    rt.block_on(async {
        let approvals = McpStdioApprovalStore::new(move || approvals_path.clone());
        approvals.approve(server).await.expect("approve stdio server");
    });
    save_servers(app, std::slice::from_ref(server));
}

/// Waits until the saved connector `id` is connected. A save in Settings starts that in the background
/// (`prewarmMcpServers([saved])`), and so does this.
pub(crate) fn connect_as_a_save_does(app: &mut AppHarness, id: &str) {
    app.state().services.mcp.prewarm(Some(id));
    app.wait_until("the connector to connect", |a| a.state().services.mcp.has_existing_connector(id));
}

/// The connector `mcp-fixture` behind a shell command the test controls. Each start is counted.
pub(crate) struct ShellConnector {
    pub(crate) server: McpServer,
    starts: PathBuf,
    ready: PathBuf,
}

impl ShellConnector {
    /// Saves and approves it. `before` runs at each start, before the command becomes the fixture; it
    /// finds the path of the ready file in `$ready`.
    pub(crate) fn add(app: &AppHarness, before: &str) -> Self {
        let file = |name: &str| app.paths().user_data.join(name);
        let (starts, ready) = (file("connector-starts.txt"), file("connector-ready.txt"));
        let command = format!(r#"ready="$3"; echo $$ >> "$1"; {before}; exec "$2""#);
        let bin = fixture_bin();
        let paths = [&starts, &bin, &ready].map(|path| path.to_string_lossy().into_owned());
        let server = McpServer {
            id: "mcp-fixture".to_owned(),
            name: "Fixture".to_owned(),
            transport: McpTransport::Stdio,
            command: Some("/bin/sh".to_owned()),
            args: ["-c".to_owned(), command, "sh".to_owned()].into_iter().chain(paths).collect(),
            enabled: true,
            exposure: aiden_mcp::exposure::McpExposure::Direct,
            ..McpServer::default()
        };
        approve_and_save(app, &server);
        Self { server, starts, ready }
    }

    /// One that ends at once unless it is ready.
    pub(crate) fn add_that_needs_to_be_ready(app: &AppHarness) -> Self {
        Self::add(app, r#"[ -e "$ready" ] || exit 1"#)
    }

    pub(crate) fn set_ready(&self, ready: bool) {
        if ready {
            std::fs::write(&self.ready, "ready").expect("the ready file");
        } else {
            std::fs::remove_file(&self.ready).expect("no ready file");
        }
    }

    /// One that starts and then never says a word.
    pub(crate) fn add_silent(app: &AppHarness) -> Self {
        Self::add(app, r#"[ -e "$ready" ] || exec sleep 60"#)
    }

    pub(crate) fn starts(&self) -> usize {
        self.pids().len()
    }

    fn pids(&self) -> Vec<String> {
        std::fs::read_to_string(&self.starts)
            .map_or_else(|_| Vec::new(), |text| text.lines().map(str::to_owned).collect())
    }

    /// Waits for the process of a start that was ended early to go. One that runs into its 10 seconds
    /// counts as a failure of the connector.
    pub(crate) fn wait_for_the_start_to_end(&self, app: &mut AppHarness) {
        app.wait_until("the connector's process to go", |_| !self.runs());
        let known = app.state().services.mcp.live_statuses();
        let failure = known.iter().filter(|status| status.server_id == self.server.id).find_map(|s| s.error.as_ref());
        assert_eq!(failure, None, "it ran until its time was over");
    }

    /// Whether a process of any start is still there.
    pub(crate) fn runs(&self) -> bool {
        self.pids().iter().any(|pid| crate::inline_visuals::process_alive(pid))
    }
}

#[test]
fn mcp_stdio_fixture_tool_reaches_desktop_turn_lazily() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();

    add_fixture_server(&app, &[]);

    // Listing configured servers after app launch must NOT start the stdio process.
    assert_eq!(app.state().services.mcp.configured_servers().len(), 1);
    assert!(app.state().services.mcp.live_statuses().is_empty(), "MCP server must not start at app launch or listing");

    // Explicit `mcp:status` connects on demand and reports the fixture's `echo` tool.
    let status = app.state().services.mcp.status("mcp-fixture");
    assert!(status.connected, "expected connected status, got error={:?}", status.error);
    assert_eq!(status.tool_count, 1);
    assert_eq!(status.tools, vec!["echo".to_owned()]);
    assert_eq!(app.state().services.mcp.live_statuses().len(), 1);

    // Send a real desktop turn where the loopback fake provider calls `fixture__echo`.
    let mut arguments = Object::new();
    arguments.insert("text", Value::from("hello from desktop turn"));
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Echo through MCP on desktop".to_owned(),
            calls: vec![ScriptedCall { name: "fixture__echo".to_owned(), arguments }],
            final_text: format!("{E2E_ASSISTANT_RESPONSE} [desktop mcp ok]"),
        })
        .expect("enqueue_tool_scenario");
    app.fill(COMPOSER_INPUT_KEY, "Echo through MCP on desktop");
    app.click_button("Send message");
    app.wait_until("MCP reply", |a| a.has_text_containing("[desktop mcp ok]"));

    let requests = app.provider.requests();
    let chat_requests: Vec<_> =
        requests.iter().filter(|r| r.body.get("tools").and_then(Value::as_array).is_some()).collect();
    assert!(
        chat_requests.len() >= 2,
        "expected initial + post-tool provider request with tools, got {} (total {})",
        chat_requests.len(),
        requests.len()
    );
    let first_tools: Vec<String> = chat_requests[0]
        .body
        .get("tools")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|t| {
            t.get("name")
                .or_else(|| t.get("function").and_then(|f| f.get("name")))
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .collect();
    assert!(
        first_tools.iter().any(|name| name == "fixture__echo"),
        "expected fixture__echo in declared desktop tools, got {first_tools:?}"
    );
    let second_body = aiden_json::to_string(&chat_requests[1].body);
    assert!(
        second_body.contains("hello from desktop turn"),
        "expected MCP tool output in second desktop provider request: {second_body}"
    );

    // The passive context meter counts the MCP tools this process already built (TS
    // context-pressure.ts `withRuntimeTools` over `peekBuiltTools`), without connecting, and stops
    // counting them once the connection's lease ends.
    let static_tokens = |a: &AppHarness| a.state().composer_snap.context.as_ref().map(|c| c.static_tokens);
    app.wait_until("context meter after the MCP turn", |a| static_tokens(a).is_some());
    let peeked = app.state().services.mcp.peek_built_tools(&["mcp-fixture".to_owned()]);
    assert_eq!(peeked.iter().map(|tool| tool.name().to_owned()).collect::<Vec<_>>(), vec!["fixture__echo".to_owned()]);
    let with_mcp = static_tokens(&app).expect("meter");

    app.state().services.mcp.disconnect("mcp-fixture");
    assert!(app.state().services.mcp.peek_built_tools(&["mcp-fixture".to_owned()]).is_empty());
    app.wait_until("context meter drops the disconnected MCP tools", |a| {
        static_tokens(a).is_some_and(|tokens| tokens < with_mcp)
    });
}

pub(crate) fn save_servers(app: &AppHarness, servers: &[McpServer]) {
    let values: Vec<Value> = servers.iter().map(McpServer::to_value).collect();
    app.state()
        .services
        .stores
        .portable
        .update(
            |doc| {
                if let Some(obj) = doc.as_object_mut() {
                    obj.insert("mcpServers", Value::Array(values.clone()));
                }
                Ok(())
            },
            &|| true,
            None,
        )
        .expect("save mcpServers");
}

/// `mcp.ts` `agentContextFor` + `collectMcpAgentTools`: tool names are made against every
/// configured server (so enabling another same-named server renames nothing), a server that
/// declares `resources` gets its resources tool, and its description and initialize instructions
/// reach the model through the `mcp_servers` section.
#[test]
fn mcp_turn_names_resources_and_server_guidance_follow_the_configuration() {
    let bin = fixture_bin();
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();

    let primary = McpServer {
        id: "mcp-primary".to_owned(),
        name: "Fixture".to_owned(),
        description: Some("Echo fixture service".to_owned()),
        transport: McpTransport::Stdio,
        command: Some(bin.to_string_lossy().into_owned()),
        args: vec![
            "--instructions".to_owned(),
            "Use echo to repeat text verbatim.".to_owned(),
            "--resources".to_owned(),
        ],
        enabled: true,
        ..McpServer::default()
    };
    // Same display name, never approved on this device: switching it on must not rename the
    // primary server's tools, and its failed launch only loses its own tools.
    let twin = McpServer { id: "mcp-twin".to_owned(), description: None, enabled: false, ..primary.clone() };

    let approvals_path = app.state().paths.user_data.join("mcp-stdio-approvals.json");
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");
    rt.block_on(async {
        McpStdioApprovalStore::new(move || approvals_path.clone()).approve(&primary).await.expect("approve");
    });
    save_servers(&app, &[primary.clone(), twin.clone()]);

    let mcp = app.state().services.mcp.clone();
    let names = |turn: &aiden_chat_orchestration::mcp::McpTurnTools| -> Vec<String> {
        turn.metadata.iter().map(|tool| tool.name.clone()).collect()
    };
    let before = mcp.turn_tools(None, None, false);
    let before_names = names(&before);
    assert_eq!(
        before_names.len(),
        2,
        "echo plus the resources tool: {before_names:?}; live: {:?}",
        mcp.live_statuses()
    );
    assert!(
        before_names.iter().any(|name| name.ends_with("__echo") && name != "fixture__echo"),
        "a configured same-named server disambiguates the prefix even while disabled: {before_names:?}"
    );
    let resources = before_names.iter().find(|name| name.starts_with("mcp_resources_")).expect("resources tool");
    let discovery = before.metadata[0].discovery.clone().expect("discovery");
    assert_eq!(discovery.description.as_deref(), Some("Echo fixture service"));
    assert_eq!(discovery.instructions.as_deref(), Some("Use echo to repeat text verbatim."));

    save_servers(&app, &[primary.clone(), McpServer { enabled: true, ..twin.clone() }]);
    let after = mcp.turn_tools(None, None, false);
    assert_eq!(names(&after), before_names, "enabling another server renames nothing");

    // The resources tool lists the server's resources over the live connection.
    let tool = after.tools.iter().find(|tool| tool.name() == resources).expect("resources tool");
    let mut list = Object::new();
    list.insert("action", Value::from("list"));
    let listed = rt
        .block_on(tool.execute(
            "call-1",
            list,
            aiden_agent_core::CancelSignal::new(),
            aiden_agent_core::ToolUpdates::new(),
        ))
        .expect("list resources");
    let listed_text = format!("{:?}", listed.content);
    assert!(listed_text.contains("today"), "listing names the fixture resource: {listed_text}");

    // A real turn carries the section with the server's description and guidance.
    save_servers(&app, &[primary.clone(), twin]);
    app.fill(COMPOSER_INPUT_KEY, "Which services are connected?");
    app.click_button("Send message");
    app.wait_until("reply", |a| a.has_text_containing(E2E_ASSISTANT_RESPONSE));
    let requests = app.provider.requests();
    let body = requests
        .iter()
        .map(|request| aiden_json::to_string(&request.body))
        // The chat-title request quotes the prompt too; the turn is the request that is not it.
        .find(|body| {
            body.contains("Which services are connected?")
                && !body.contains("Write a concise title for this coding conversation.")
        })
        .expect("turn request");
    assert!(body.contains("<mcp_servers>"), "the turn carries the mcp_servers section: {body}");
    assert!(body.contains("Echo fixture service"), "server description reaches the model");
    // The workspace chat runs in the codemode lane (`renderMcpServersSection` with `codemode`
    // declared): the section points at describeNamespace for the full guidance instead of inlining
    // it ("Without codemode describeNamespace is unreachable, so the full guidance rides here").
    assert!(
        body.contains(r#"Full service guidance: describeNamespace(\"<handle>\") in codemode."#),
        "server guidance is reachable through describeNamespace: {body}"
    );
    assert!(body.contains("(via codemode or tool_search)"), "an Auto server is reached via codemode: {body}");
    assert!(!body.contains("Use echo to repeat text verbatim."), "the guidance is not inlined in a codemode turn");

    mcp.disconnect("mcp-primary");
}

/// Launch (`main/index.ts:3879-3882`): Settings → Connectors shows the tools a connector last listed
/// while its command is still starting in the background, and the first chat call uses that start.
/// rust-only: main covers this in the manager, not through the app
#[test]
fn a_relaunched_app_shows_kept_tools_before_the_connector_is_up_and_a_chat_can_call_them() {
    let bin = fixture_bin();
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.resize((1280.0, 900.0));
    app.finish_lm_studio_onboarding();

    // The command notes each start in a file, waits for the gate, then becomes the fixture.
    let starts = app.paths().user_data.join("fixture-starts.txt");
    let gate = app.paths().user_data.join("fixture-gate.txt");
    std::fs::write(&gate, "open").expect("open the gate");
    let started = |path: &Path| std::fs::read_to_string(path).map_or(0, |text| text.lines().count());
    let server = McpServer {
        id: "mcp-kept".to_owned(),
        name: "Fixture".to_owned(),
        transport: McpTransport::Stdio,
        command: Some("/bin/sh".to_owned()),
        args: vec![
            "-c".to_owned(),
            r#"echo start >> "$1"; while [ ! -e "$3" ] && [ -e "$1" ]; do sleep 0.05; done; exec "$2""#.to_owned(),
            "sh".to_owned(),
            starts.to_string_lossy().into_owned(),
            bin.to_string_lossy().into_owned(),
            gate.to_string_lossy().into_owned(),
        ],
        enabled: true,
        exposure: aiden_mcp::exposure::McpExposure::Direct,
        ..McpServer::default()
    };
    let approvals_path = app.paths().user_data.join("mcp-stdio-approvals.json");
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");
    rt.block_on(async {
        McpStdioApprovalStore::new(move || approvals_path.clone()).approve(&server).await.expect("approve");
    });
    save_servers(&app, std::slice::from_ref(&server));
    assert_eq!(app.state().services.mcp.turn_tools(None, None, false).tools.len(), 1);
    assert_eq!(started(&starts), 1);
    let kept = app.paths().user_data.join("mcp-tool-catalog-cache.json");
    app.wait_until("the listing on disk", |_| std::fs::read_to_string(&kept).is_ok_and(|text| text.contains("echo")));

    std::fs::remove_file(&gate).expect("close the gate");
    let mut app = app.relaunch();
    app.resize((1280.0, 900.0));
    app.wait_until("the kept tools", |a| a.state().services.mcp.tool_list("mcp-kept").is_some());
    app.click_button("Settings");
    let page = aiden_feature_settings::shell::nav_key(aiden_settings_core::SettingsPageId::SkillsConnectors);
    app.wait_until("Settings nav", |a| a.h.by_key(&page).is_some());
    app.click_key(&page);
    app.wait_until("Connectors tab", |a| a.role("tab", "Connectors").is_some());
    app.click_role("tab", "Connectors");
    let tile = aiden_feature_settings::mcp::view::connector_tile_key(&server.id);
    app.wait_until("the connector", |a| a.h.by_key(&tile).is_some());
    app.click_key(&tile);
    app.wait_until("the kept tool in Settings", |a| a.h.by_key("mcp-tool-switch-mcp-kept-echo").is_some());
    app.wait_until("the background start", |_| started(&starts) == 2);
    assert!(!app.state().services.mcp.has_existing_connector(&server.id), "the tools showed before a connection");
    std::fs::write(&gate, "open").expect("open the gate");
    app.wait_until("the launch connection", |a| a.state().services.mcp.has_existing_connector("mcp-kept"));
    app.click_button("Back to app");

    let mut arguments = Object::new();
    arguments.insert("text", Value::from("hello after relaunch"));
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Echo through the kept connector".to_owned(),
            calls: vec![ScriptedCall { name: "fixture__echo".to_owned(), arguments }],
            final_text: format!("{E2E_ASSISTANT_RESPONSE} [kept tool ok]"),
        })
        .expect("enqueue_tool_scenario");
    app.fill(COMPOSER_INPUT_KEY, "Echo through the kept connector");
    app.click_button("Send message");
    app.wait_until("the kept tool's reply", |a| a.has_text_containing("[kept tool ok]"));
    assert!(
        app.provider.requests().iter().any(|request| {
            let body = aiden_json::to_string(&request.body);
            body.contains("hello after relaunch") && body.contains("fixture__echo")
        }),
        "the tool's answer went back to the model"
    );
    assert_eq!(started(&starts), 2, "the launch connection serves the call");
}

/// A connector whose tools were never listed and that takes long to start holds up neither the window
/// nor Settings, and its command is started once.
/// rust-only: main reads what the Bots are allowed without blocking its window
#[test]
fn a_connector_that_is_slow_to_start_holds_up_neither_the_launch_nor_settings() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let starts = app.paths().user_data.join("fixture-starts.txt");
    let gate = app.paths().user_data.join("fixture-gate.txt");
    let started = |path: &Path| std::fs::read_to_string(path).map_or(0, |text| text.lines().count());
    let server = McpServer {
        id: "mcp-slow".to_owned(),
        name: "Fixture".to_owned(),
        transport: McpTransport::Stdio,
        command: Some("/bin/sh".to_owned()),
        args: vec![
            "-c".to_owned(),
            r#"echo start >> "$1"; while [ ! -e "$3" ]; do sleep 0.05; done; exec "$2""#.to_owned(),
            "sh".to_owned(),
            starts.to_string_lossy().into_owned(),
            fixture_bin().to_string_lossy().into_owned(),
            gate.to_string_lossy().into_owned(),
        ],
        enabled: true,
        exposure: aiden_mcp::exposure::McpExposure::Direct,
        ..McpServer::default()
    };
    let approvals_path = app.paths().user_data.join("mcp-stdio-approvals.json");
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");
    rt.block_on(async {
        McpStdioApprovalStore::new(move || approvals_path.clone()).approve(&server).await.expect("approve");
    });
    save_servers(&app, std::slice::from_ref(&server));

    let before = started(&starts);
    let mut app = app.relaunch();
    app.click_button("Settings");
    let page = aiden_feature_settings::shell::nav_key(aiden_settings_core::SettingsPageId::Approvals);
    app.wait_until("Settings nav", |a| a.h.by_key(&page).is_some());
    std::fs::write(&gate, "open").expect("open the gate");
    app.wait_until("the connection", |a| a.state().services.mcp.has_existing_connector("mcp-slow"));
    // A window that waits gives the connector up after 10 s, and its command is started again.
    assert_eq!(started(&starts), before + 1, "one start serves the launch and what the Bots are allowed");
}

/// `mcpManager.closeAll({ final: true })` in the quit path: whatever still holds the connector
/// manager after a quit has no connection, no tools and no way to start the command again.
/// rust-only: main covers this in the manager, not through the app
#[test]
fn quitting_closes_connectors_for_good_and_keeps_their_tools_for_the_next_launch() {
    let bin = fixture_bin();
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let server = McpServer {
        id: "mcp-quit".to_owned(),
        name: "Fixture".to_owned(),
        transport: McpTransport::Stdio,
        command: Some(bin.to_string_lossy().into_owned()),
        enabled: true,
        exposure: aiden_mcp::exposure::McpExposure::Direct,
        ..McpServer::default()
    };
    let approvals_path = app.paths().user_data.join("mcp-stdio-approvals.json");
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");
    rt.block_on(async {
        McpStdioApprovalStore::new(move || approvals_path.clone()).approve(&server).await.expect("approve");
    });
    save_servers(&app, std::slice::from_ref(&server));
    // As a reply cut short by the quit would hold it.
    let held = app.state().services.mcp.clone();
    assert_eq!(held.turn_tools(None, None, false).tools.len(), 1);
    assert!(held.has_existing_connector(&server.id));

    let mut app = app.relaunch();
    assert!(!held.has_existing_connector(&server.id), "the quit closed the connection");
    assert!(held.turn_tools(None, None, false).tools.is_empty(), "a closed manager offers nothing");
    assert!(!held.has_existing_connector(&server.id), "and starts nothing");
    app.wait_until("the kept tools", |a| a.state().services.mcp.tool_list("mcp-quit").is_some());
}
