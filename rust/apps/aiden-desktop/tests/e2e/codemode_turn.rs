//! End-to-end desktop test: a workspace chat runs in the codemode lane (`workspaceCodemodeEnabled`).
//! An Auto MCP server's tool is deferred behind `codemode` / `tool_search` (`partitionPiCodemodeTools`)
//! instead of declared, and a model-written script reaches it through the embedded QuickJS sandbox,
//! the harness's nested tool call, and the real stdio MCP fixture.

use std::path::{Path, PathBuf};
use std::process::Command;

use aiden_desktop::view::COMPOSER_INPUT_KEY;
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options};
use aiden_fake_provider::{ScriptedCall, ToolScenario};
use aiden_json::{Object, Value};
use aiden_mcp::approvals::McpStdioApprovalStore;
use aiden_mcp::server::{McpServer, McpTransport};

fn fixture_bin() -> PathBuf {
    let exe = std::env::current_exe().expect("current_exe");
    let profile_dir = exe
        .ancestors()
        .find(|dir| dir.file_name().is_some_and(|name| name == "debug" || name == "release"))
        .expect("cargo profile dir");
    let candidate = profile_dir.join("aiden-mcp-stdio-fixture");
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

fn declared_tool_names(body: &Value) -> Vec<String> {
    body.get("tools")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|tool| {
            tool.get("name")
                .or_else(|| tool.get("function").and_then(|function| function.get("name")))
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .collect()
}

#[test]
fn a_workspace_turn_reaches_a_deferred_mcp_tool_through_a_codemode_script() {
    let bin = fixture_bin();
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();

    let server = McpServer {
        id: "mcp-fixture".to_owned(),
        name: "Fixture".to_owned(),
        transport: McpTransport::Stdio,
        command: Some(bin.to_string_lossy().into_owned()),
        args: Vec::new(),
        enabled: true,
        ..McpServer::default()
    };
    let approvals_path = app.state().paths.user_data.join("mcp-stdio-approvals.json");
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");
    rt.block_on(async {
        let approvals = McpStdioApprovalStore::new(move || approvals_path.clone());
        approvals.approve(&server).await.expect("approve stdio server");
    });
    app.state()
        .services
        .stores
        .portable
        .update(
            |doc| {
                if let Some(obj) = doc.as_object_mut() {
                    obj.insert("mcpServers", Value::Array(vec![server.to_value()]));
                }
                Ok(())
            },
            &|| true,
            None,
        )
        .expect("save mcpServers");

    // The model writes a script: it searches for the deferred tool, calls it, and shows the echo.
    let mut arguments = Object::new();
    arguments.insert(
        "code",
        Value::from(
            r#"const found = await searchTools("echo");
const r = await tools.fixture__echo({ text: "hello through codemode" });
text({ found: found.tools.map((t) => t.name), echoed: r.content[0].text, isError: r.isError, sandbox: [typeof process, typeof require, typeof fetch] });"#,
        ),
    );
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Echo through codemode on desktop".to_owned(),
            calls: vec![ScriptedCall { name: "codemode".to_owned(), arguments }],
            final_text: format!("{E2E_ASSISTANT_RESPONSE} [desktop codemode ok]"),
        })
        .expect("enqueue_tool_scenario");
    app.fill(COMPOSER_INPUT_KEY, "Echo through codemode on desktop");
    app.click_button("Send message");
    app.wait_until("codemode reply", |a| a.has_text_containing("[desktop codemode ok]"));

    let requests = app.provider.requests();
    let chat_requests: Vec<_> =
        requests.iter().filter(|r| r.body.get("tools").and_then(Value::as_array).is_some()).collect();
    assert!(chat_requests.len() >= 2, "expected initial + post-tool requests, got {}", chat_requests.len());
    let first_tools = declared_tool_names(&chat_requests[0].body);
    assert!(first_tools.iter().any(|name| name == "codemode"), "codemode is declared: {first_tools:?}");
    assert!(first_tools.iter().any(|name| name == "tool_search"), "tool_search is declared: {first_tools:?}");
    assert!(
        !first_tools.iter().any(|name| name == "fixture__echo"),
        "an Auto server's tool stays deferred behind codemode: {first_tools:?}"
    );

    let second_body = aiden_json::to_string(&chat_requests[1].body);
    assert!(
        second_body.contains("hello through codemode"),
        "the nested MCP call's result reached the script and the model: {second_body}"
    );
    assert!(second_body.contains("fixture__echo"), "searchTools found the deferred tool: {second_body}");
    assert!(
        second_body.contains(r#"[\"undefined\",\"undefined\",\"undefined\"]"#),
        "the sandbox has no process, require or fetch: {second_body}"
    );
    assert!(!second_body.contains("Codemode script:"), "the script did not fail: {second_body}");
    assert!(!second_body.contains("Codemode sandbox:"), "the sandbox did not crash: {second_body}");
}
