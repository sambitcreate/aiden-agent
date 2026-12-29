//! Rust-only (TS covers these over `llm-client` / `notice-delivery-main` unit fakes): who a turn
//! serves comes from its own start options, through the real desktop.
//! - A woken follow-up runs as TS `UNATTENDED_FOLLOW_UP_GENERATION` (`unattended: true`,
//!   `allowMcpTools: false`): no window-only tool, no MCP connection.
//! - The Subagents panel's Resume runs as `workflowResumeGeneration(id)`: only its own workflow.
//! - `subagent({ action: "list" })` answers with the real inventory.
//! - `AIDEN_SUBAGENT_PIPELINES_ENABLED=0` withdraws pipelines from the declaration.

use std::path::{Path, PathBuf};
use std::process::Command;

use aiden_chat_orchestration::notice_delivery::{AgentNoticePost, StartTurnResult};
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options, ScriptedCall, ToolScenario};
use aiden_json::{Object, Value};
use aiden_mcp::approvals::McpStdioApprovalStore;
use aiden_mcp::server::{McpServer, McpTransport};
use aiden_shared::follow_through::{AgentNoticeSource, AgentNoticeTone, agent_notice};

fn object(val: Value) -> Object {
    val.as_object().expect("json object").clone()
}

fn launched(options: Options) -> AppHarness {
    let mut app = AppHarness::launch(options);
    app.finish_lm_studio_onboarding();
    app
}

fn workspace() -> Options {
    Options::default().with_workspace("Aiden E2E workspace").with_workspace_permission("full")
}

/// The chat-completion requests whose body carries `needle`.
fn requests_with(app: &AppHarness, needle: &str) -> Vec<Value> {
    app.provider
        .requests()
        .into_iter()
        .filter(|r| r.url == "/v1/chat/completions")
        .filter(|r| aiden_json::to_string(&r.body).contains(needle))
        // The chat's turn, not its title request.
        .filter(|r| r.body.get("tools").and_then(Value::as_array).is_some_and(|tools| !tools.is_empty()))
        .map(|r| r.body)
        .collect()
}

fn declared_tools(body: &Value) -> Vec<String> {
    body.get("tools")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|t| t.get("name").or_else(|| t.get("function").and_then(|f| f.get("name"))).and_then(Value::as_str))
        .map(str::to_owned)
        .collect()
}

/// Every tool result the turn handed back to the model (its last request carrying `needle`
/// holds them all).
fn tool_result(app: &AppHarness, needle: &str) -> String {
    requests_with(app, needle)
        .last()
        .and_then(|body| body.get("messages").and_then(Value::as_array).cloned())
        .into_iter()
        .flatten()
        .filter(|m| m.get("role").and_then(Value::as_str) == Some("tool"))
        .map(|m| aiden_json::to_string(m.get("content").unwrap_or(&Value::Null)))
        .collect::<Vec<_>>()
        .join("\n")
}

fn subagent_declaration(body: &Value) -> String {
    body.get("tools")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .find(|t| {
            t.get("name").or_else(|| t.get("function").and_then(|f| f.get("name"))).and_then(Value::as_str)
                == Some("subagent")
        })
        .map(aiden_json::to_string)
        .unwrap_or_default()
}

fn notice_post(chat_id: &str, text: &str) -> AgentNoticePost {
    let notice =
        agent_notice(AgentNoticeSource::CheckBack, AgentNoticeTone::Info, "Checking back", "See the deploy", false)
            .expect("a notice");
    AgentNoticePost { chat_id: chat_id.to_owned(), notice: notice.to_value(), text: text.to_owned(), wake: true }
}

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
        .args(["build", "--locked", "--manifest-path"])
        .arg(&manifest)
        .args(["-p", "aiden-mcp", "--bin", "aiden-mcp-stdio-fixture"])
        .env("CARGO_TARGET_DIR", target_dir)
        .status()
        .expect("build aiden-mcp-stdio-fixture");
    assert!(status.success(), "cargo build aiden-mcp-stdio-fixture failed");
    candidate
}

/// Saves and approves an always-visible stdio fixture server, as `mcp_turn.rs` does.
fn configure_mcp_fixture(app: &AppHarness) {
    let server = McpServer {
        id: "mcp-fixture".to_owned(),
        name: "Fixture".to_owned(),
        transport: McpTransport::Stdio,
        command: Some(fixture_bin().to_string_lossy().into_owned()),
        enabled: true,
        exposure: aiden_mcp::exposure::McpExposure::Direct,
        ..McpServer::default()
    };
    let approvals_path = app.state().paths.user_data.join("mcp-stdio-approvals.json");
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");
    rt.block_on(async {
        McpStdioApprovalStore::new(move || approvals_path.clone()).approve(&server).await.expect("approve")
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
}

/// TS `notice-delivery-main.ts` `startTurn` runs `UNATTENDED_FOLLOW_UP_GENERATION`: the woken
/// turn is not the window's person, so window-only tools refuse and no MCP server connects.
#[test]
fn a_woken_follow_up_cannot_use_window_tools_and_connects_no_mcp_server() {
    let mut app = launched(workspace());
    app.send("Watch the deploy");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let chat_id = app.state().open_chat_id().expect("the chat").to_owned();
    configure_mcp_fixture(&app);
    assert!(app.state().services.mcp.live_statuses().is_empty());

    let text = "[Aiden follow-up: check-back]\n\nWOKEN_TURN_AUDIENCE the deploy finished.";
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "WOKEN_TURN_AUDIENCE".to_owned(),
            calls: vec![ScriptedCall {
                name: "todo".to_owned(),
                arguments: object(aiden_json::json!({ "action": "list" })),
            }],
            final_text: "Woken turn done.".to_owned(),
        })
        .expect("enqueue woken scenario");

    let (reply, mut started) = tokio::sync::oneshot::channel();
    let chat = chat_id.clone();
    let post = notice_post(&chat_id, text);
    app.h.update(move |s, _| {
        aiden_desktop::notice_delivery::apply(
            s,
            aiden_desktop::notice_delivery::NoticeOp::StartTurn(chat, Some(post), reply),
        );
    });
    let result = started.try_recv().expect("answered at once").expect("no thrown error");
    let StartTurnResult::Started { stream_id, .. } = &result else { panic!("the notice wakes the chat: {result:?}") };
    assert!(stream_id.starts_with("followup-"), "{stream_id}");
    app.wait_until("the woken turn ends", |a| a.has_text_containing("Woken turn done."));
    assert!(scenario.state().error.is_none());

    let refused = tool_result(&app, "WOKEN_TURN_AUDIENCE");
    assert!(refused.contains("not available in this turn"), "todo is a window tool: {refused}");
    let first = requests_with(&app, "WOKEN_TURN_AUDIENCE");
    let declared = declared_tools(first.first().expect("the woken request"));
    assert!(!declared.iter().any(|name| name == "fixture__echo"), "{declared:?}");
    assert!(app.state().services.mcp.live_statuses().is_empty(), "a woken turn connects no MCP server");
}

/// TS `workflowResumeGeneration(id)`: the panel's Resume turn may resume only that workflow; a
/// pipeline or another workflow is refused.
#[test]
fn a_panel_resume_turn_may_resume_only_its_own_workflow() {
    use aiden_desktop::subagent_panel_resume::PanelResumeEvent;
    use aiden_subagent_tools::workflow::resume_service as resume;

    let mut app = launched(workspace());
    app.send("Run the release workflow");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let chat_id = app.state().open_chat_id().expect("the chat").to_owned();

    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "RESUME_TURN_AUDIENCE".to_owned(),
            calls: vec![
                ScriptedCall {
                    name: "subagent".to_owned(),
                    arguments: object(aiden_json::json!({ "action": "resume_workflow", "workflowId": "wf-other" })),
                },
                ScriptedCall {
                    name: "subagent".to_owned(),
                    arguments: object(aiden_json::json!({ "action": "resume_workflow", "workflowId": "wf-granted" })),
                },
                ScriptedCall {
                    name: "subagent".to_owned(),
                    arguments: object(aiden_json::json!({
                        "action": "run_pipeline",
                        "pipeline": { "label": "Sneaky", "lanes": [{ "laneId": "lane-a", "stages": [
                            { "key": "look", "role": "scout", "task": "Look around." }
                        ] }] }
                    })),
                },
            ],
            final_text: "Resume turn done.".to_owned(),
        })
        .expect("enqueue resume scenario");

    let notice = agent_notice(AgentNoticeSource::Subagent, AgentNoticeTone::Info, "Resuming", "Release", false)
        .expect("a notice");
    let post = resume::AgentNoticePost {
        chat_id: chat_id.clone(),
        notice,
        text: "RESUME_TURN_AUDIENCE resume workflow wf-granted.".to_owned(),
        wake: true,
    };
    let (reply, mut started) = tokio::sync::oneshot::channel();
    let chat = chat_id.clone();
    app.h.update(move |s, _| {
        aiden_desktop::subagent_panel_resume::handle(
            s,
            PanelResumeEvent::StartTurn {
                chat_id: chat,
                post: Some(post),
                workflow_id: "wf-granted".to_owned(),
                reply,
            },
        );
    });
    let result = started.try_recv().expect("answered at once");
    assert!(matches!(result, resume::StartTurnResult::Started { .. }), "{result:?}");
    app.wait_until("the resume turn ends", |a| a.has_text_containing("Resume turn done."));
    assert!(scenario.state().error.is_none());

    let results = tool_result(&app, "RESUME_TURN_AUDIENCE");
    // The other workflow and the pipeline are refused; the granted resume gets past the refusal
    // (it then finds no such workflow, which is the resume service's own answer).
    let refused = results.matches("cannot launch, retry, resume, or detach helpers").count();
    assert_eq!(refused, 2, "only the granted resume passes: {results}");
    assert!(!results.contains("\"status\":\"started\""), "no pipeline starts: {results}");
}

/// TS `subagent({ action: "list" })` returns `subagentToolInventory`: the models a helper can run
/// on, the current model and the efforts.
#[test]
fn the_subagent_list_action_returns_the_real_inventory() {
    let mut app = launched(Options {
        catalog: Some(vec!["aiden-e2e-default".to_owned(), "aiden-e2e-second".to_owned()]),
        ..workspace()
    });
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "LIST_HELPER_INVENTORY".to_owned(),
            calls: vec![ScriptedCall {
                name: "subagent".to_owned(),
                arguments: object(aiden_json::json!({ "action": "list" })),
            }],
            final_text: "Listed.".to_owned(),
        })
        .expect("enqueue list scenario");
    app.send("LIST_HELPER_INVENTORY what can helpers use?");
    app.wait_until("the list turn ends", |a| a.has_text_containing("Listed."));
    assert!(scenario.state().error.is_none());

    let listed = tool_result(&app, "LIST_HELPER_INVENTORY");
    assert!(listed.contains("listed"), "{listed}");
    assert!(listed.contains("currentModel"), "{listed}");
    assert!(listed.contains("aiden-e2e-second"), "both catalog models are listed: {listed}");
    assert!(listed.contains("efforts"), "{listed}");
}

/// TS `subagentPipelinesEnabled(env)`: `AIDEN_SUBAGENT_PIPELINES_ENABLED=0` rolls pipelines (and
/// the workflow scripts and resume built on them) out of the subagent declaration.
#[test]
fn the_pipelines_rollback_switch_withdraws_pipelines_from_the_declaration() {
    let declaration = |options: Options, marker: &str| {
        let mut app = launched(options);
        // The model loads `subagent` before it is declared (main/services/on-demand-tools.ts:32).
        app.provider
            .enqueue_tool_scenario(ToolScenario {
                prompt: marker.to_owned(),
                calls: vec![ScriptedCall {
                    name: "load_tools".to_owned(),
                    arguments: object(aiden_json::json!({ "names": ["subagent"] })),
                }],
                final_text: "Planned.".to_owned(),
            })
            .expect("enqueue load scenario");
        app.send(&format!("{marker} plan the release"));
        app.wait_until("the turn ends", |a| a.has_text_containing("Planned."));
        let requests = requests_with(&app, marker);
        requests.iter().map(subagent_declaration).find(|declared| !declared.is_empty()).unwrap_or_default()
    };
    let on = declaration(workspace(), "PIPELINES_ON");
    assert!(on.contains("run_pipeline"), "pipelines are declared by default: {on}");
    let off = declaration(workspace().with_env("AIDEN_SUBAGENT_PIPELINES_ENABLED", "0"), "PIPELINES_OFF");
    assert!(!off.is_empty(), "the subagent tool is still declared");
    for action in ["run_pipeline", "run_workflow", "resume_workflow"] {
        assert!(!off.contains(action), "{action} is rolled back: {off}");
    }
}
