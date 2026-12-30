//! port-of: main/services/pi-codemode.test.ts

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_agent_core::{
    AfterToolCallContext, AfterToolCallResult, AgentContext, AgentError, AgentHooks, AgentMessage, AgentTool,
    AgentToolResult, CancelSignal, NoHooks, RunToolCallOptions, ToolDiscoveryMetadata, ToolFailure, ToolUpdates,
    run_tool_call,
};
use aiden_agent_runtime::codemode::{
    CodemodeExecuteFuture, CodemodeToolOutcome, MAX_CODEMODE_TOOLS, PiCodemodeHost, codemode_result_schema,
    create_pi_codemode_tool, partition_pi_codemode_tools,
};
use aiden_agent_runtime::tool_discovery::DiscoverySettledFuture;
use aiden_core::FakeClock;
use aiden_json::{Object, Value, json, to_string};
use aiden_pi_ai::{AssistantMessage, Content, ImageContent, StopReason, ToolCall, Usage, UsageCost};
use aiden_tools::mcp_tool_result::{
    MAX_MCP_RESULT_TEXT_CHARS, MAX_MCP_SCRIPT_STRUCTURED_BYTES, execute_mcp_agent_tool,
};
use aiden_tools::tool_output_context::ToolContent;
use async_trait::async_trait;

fn item_text(block: &Content) -> String {
    let Content::Text(t) = block else { panic!("expected text block") };
    if let Some(rest) = t.text.strip_prefix("==> text ")
        && let Some((_, after)) = rest.split_once(" <==\n")
    {
        return after.to_owned();
    }
    t.text.clone()
}

fn script_text(result: &AgentToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|c| match c {
            Content::Text(t) => Some(t.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn code_args(code: &str) -> Object {
    let mut o = Object::new();
    o.insert("code", Value::from(code));
    o
}

#[derive(Clone)]
struct SimpleTool {
    name: String,
    label: String,
    description: String,
    parameters: Value,
    output_schema: Option<Value>,
    codemode: Option<bool>,
    discovery: Option<ToolDiscoveryMetadata>,
}

impl SimpleTool {
    fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            label: name.to_owned(),
            description: format!("Tool {name}"),
            parameters: json!({ "type": "object", "properties": { "path": { "type": "string" } }, "required": ["path"] }),
            output_schema: None,
            codemode: None,
            discovery: None,
        }
    }
}

#[async_trait]
impl AgentTool for SimpleTool {
    fn name(&self) -> &str {
        &self.name
    }
    fn label(&self) -> &str {
        &self.label
    }
    fn description(&self) -> &str {
        &self.description
    }
    fn parameters(&self) -> &Value {
        &self.parameters
    }
    fn output_schema(&self) -> Option<&Value> {
        self.output_schema.as_ref()
    }
    fn codemode(&self) -> Option<bool> {
        self.codemode
    }
    fn discovery(&self) -> Option<ToolDiscoveryMetadata> {
        self.discovery.clone()
    }
    async fn execute(
        &self,
        _id: &str,
        _args: Object,
        _signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        Ok(AgentToolResult {
            content: vec![Content::text("fixture contents")],
            details: Some(json!({ "private": "host-only" })),
            ..AgentToolResult::default()
        })
    }
}

struct RecordingHost {
    tools: Arc<Mutex<Vec<Arc<dyn AgentTool>>>>,
    calls: Arc<Mutex<Vec<(String, String, Value)>>>,
    on_exec: Arc<dyn Fn(String, String, Value, CancelSignal) -> CodemodeExecuteFuture + Send + Sync>,
    settled: Option<Arc<dyn Fn(CancelSignal) -> Option<DiscoverySettledFuture> + Send + Sync>>,
}

impl PiCodemodeHost for RecordingHost {
    fn tools(&self) -> Vec<Arc<dyn AgentTool>> {
        self.tools.lock().unwrap().clone()
    }
    fn execute_tool(&self, parent: String, name: String, args: Value, signal: CancelSignal) -> CodemodeExecuteFuture {
        self.calls.lock().unwrap().push((parent.clone(), name.clone(), args.clone()));
        (self.on_exec)(parent, name, args, signal)
    }
    fn settled(&self, signal: CancelSignal) -> Option<DiscoverySettledFuture> {
        self.settled.as_ref().and_then(|f| f(signal))
    }
}

type RecordedCalls = Arc<Mutex<Vec<(String, String, Value)>>>;

fn fixture() -> (Arc<dyn AgentTool>, RecordedCalls) {
    let read = Arc::new(SimpleTool::new("read_file"));
    let ask = Arc::new(SimpleTool::new("ask_user_question"));
    let calls = Arc::new(Mutex::new(Vec::new()));
    let host = Arc::new(RecordingHost {
        tools: Arc::new(Mutex::new(vec![read, ask])),
        calls: Arc::clone(&calls),
        on_exec: Arc::new(|_, _, _, _| {
            Box::pin(async {
                CodemodeToolOutcome {
                    result: AgentToolResult {
                        content: vec![Content::text("fixture contents")],
                        structured_content: Some(json!({ "count": 42 })),
                        details: Some(json!({ "private": "host-only" })),
                        ..AgentToolResult::default()
                    },
                    is_error: false,
                }
            })
        }),
        settled: None,
    });
    (create_pi_codemode_tool(host), calls)
}

/// ts: real codemode worker calls only admitted host tools and projects public results
#[tokio::test]
async fn real_codemode_worker_calls_only_admitted_host_tools_and_projects_public_results() {
    let (tool, calls) = fixture();
    let result = tool
        .execute(
            "parent",
            code_args(
                r#"const r = await tools.read_file({path:"demo.txt"}); text({count:r.structuredContent.count, private:r.details ?? null});"#,
            ),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(false));
    let parsed = aiden_json::parse(&item_text(&result.content[0])).unwrap();
    assert_eq!(parsed, json!({ "count": 42, "private": null }));
    assert_eq!(
        *calls.lock().unwrap(),
        vec![("parent".to_owned(), "read_file".to_owned(), json!({ "path": "demo.txt" }))]
    );

    let denied = tool
        .execute("other", code_args("await tools.ask_user_question({});"), CancelSignal::new(), ToolUpdates::new())
        .await
        .unwrap();
    assert_eq!(denied.is_error, Some(true));
    assert_eq!(calls.lock().unwrap().len(), 1);
}

/// ts: codemode sandbox has no ambient Node or network authority and exposes argument discovery
#[tokio::test]
async fn codemode_sandbox_has_no_ambient_node_or_network_authority_and_exposes_argument_discovery() {
    let (tool, _) = fixture();
    let result = tool
        .execute(
            "parent",
            code_args(
                r#"text([typeof process, typeof require, typeof fetch]); text(await describeTool("read_file"));"#,
            ),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(false));
    assert_eq!(
        aiden_json::parse(&item_text(&result.content[0])).unwrap(),
        json!(["undefined", "undefined", "undefined"])
    );
    assert!(item_text(&result.content[1]).contains("path: string"));
}

/// ts: codemode values persist only within their owning chat runtime
#[tokio::test]
async fn codemode_values_persist_only_within_their_owning_chat_runtime() {
    let (first, _) = fixture();
    let (second, _) = fixture();
    let saved = first
        .execute("a", code_args(r#"store("answer", {value:42});"#), CancelSignal::new(), ToolUpdates::new())
        .await
        .unwrap();
    assert_eq!(saved.is_error, Some(false));
    let loaded = first
        .execute("b", code_args(r#"text(load("answer"));"#), CancelSignal::new(), ToolUpdates::new())
        .await
        .unwrap();
    assert_eq!(aiden_json::parse(&item_text(&loaded.content[0])).unwrap(), json!({ "value": 42 }));
    let isolated = second
        .execute("c", code_args(r#"text(load("answer") === undefined);"#), CancelSignal::new(), ToolUpdates::new())
        .await
        .unwrap();
    assert_eq!(item_text(&isolated.content[0]), "true");
}

/// ts: unawaited nested calls settle their cancellation before the parent tool returns
#[tokio::test]
async fn unawaited_nested_calls_settle_their_cancellation_before_the_parent_tool_returns() {
    let started = Arc::new(AtomicBool::new(false));
    let settled = Arc::new(AtomicBool::new(false));
    let started_ref = Arc::clone(&started);
    let settled_ref = Arc::clone(&settled);
    let host = Arc::new(RecordingHost {
        tools: Arc::new(Mutex::new(vec![Arc::new(SimpleTool::new("read_file"))])),
        calls: Arc::new(Mutex::new(Vec::new())),
        on_exec: Arc::new(move |_, _, _, sig| {
            let st = Arc::clone(&started_ref);
            let se = Arc::clone(&settled_ref);
            Box::pin(async move {
                st.store(true, Ordering::SeqCst);
                sig.cancelled().await;
                tokio::task::yield_now().await;
                se.store(true, Ordering::SeqCst);
                CodemodeToolOutcome { result: AgentToolResult::default(), is_error: true }
            })
        }),
        settled: None,
    });
    let tool = create_pi_codemode_tool(host);
    tool.execute(
        "parent",
        code_args(r#"tools.read_file({}); await describeTool("read_file"); text("done");"#),
        CancelSignal::new(),
        ToolUpdates::new(),
    )
    .await
    .unwrap();
    assert!(started.load(Ordering::SeqCst));
    assert!(settled.load(Ordering::SeqCst));
}

/// ts: script cancellation terminates the worker and reaches pending host calls
#[tokio::test]
async fn script_cancellation_terminates_the_worker_and_reaches_pending_host_calls() {
    let started = Arc::new(tokio::sync::Notify::new());
    let cancelled = Arc::new(AtomicBool::new(false));
    let started_ref = Arc::clone(&started);
    let cancelled_ref = Arc::clone(&cancelled);
    let host = Arc::new(RecordingHost {
        tools: Arc::new(Mutex::new(vec![Arc::new(SimpleTool::new("read_file"))])),
        calls: Arc::new(Mutex::new(Vec::new())),
        on_exec: Arc::new(move |_, _, _, sig| {
            let st = Arc::clone(&started_ref);
            let c = Arc::clone(&cancelled_ref);
            Box::pin(async move {
                st.notify_one();
                sig.cancelled().await;
                c.store(true, Ordering::SeqCst);
                CodemodeToolOutcome { result: AgentToolResult::default(), is_error: true }
            })
        }),
        settled: None,
    });
    let tool = create_pi_codemode_tool(host);
    let cancel = CancelSignal::new();
    let sig = cancel.clone();
    let run = tokio::spawn(async move {
        tool.execute("parent", code_args("await tools.read_file({});"), sig, ToolUpdates::new()).await
    });
    started.notified().await;
    cancel.cancel();
    let result = run.await.unwrap().unwrap();
    assert_eq!(result.is_error, Some(true));
    assert!(cancelled.load(Ordering::SeqCst));
}

/// ts: codemode bounds model-facing output and reports script failures
#[tokio::test]
async fn codemode_bounds_model_facing_output_and_reports_script_failures() {
    let (tool, _) = fixture();
    let bounded = tool
        .execute("parent", code_args(r#"text("x".repeat(50000));"#), CancelSignal::new(), ToolUpdates::new())
        .await
        .unwrap();
    assert_eq!(bounded.is_error, Some(false));
    let combined = script_text(&bounded);
    assert!(combined.len() < 33_000);
    assert!(combined.contains("truncated"));

    let failed = tool
        .execute("parent", code_args(r#"throw new Error("script failed");"#), CancelSignal::new(), ToolUpdates::new())
        .await
        .unwrap();
    assert_eq!(failed.is_error, Some(true));
}

/// ts: codemode discloses omitted text after an exact output boundary
#[tokio::test]
async fn codemode_discloses_omitted_text_after_an_exact_output_boundary() {
    let (tool, _) = fixture();
    for prefix in [
        r#"text("x".repeat(32000));"#,
        r#"text("x".repeat(16000)); text("y".repeat(16000));"#,
        r#"text("x".repeat(32001));"#,
    ] {
        let code = format!(r#"{prefix} text("TESTS FAILED"); text("additional detail");"#);
        let result = tool.execute("boundary", code_args(&code), CancelSignal::new(), ToolUpdates::new()).await.unwrap();
        let texts: Vec<&str> = result
            .content
            .iter()
            .filter_map(|p| match p {
                Content::Text(t) => Some(t.text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(result.is_error, Some(false));
        assert_eq!(
            texts.iter().filter(|&&t| t == "[Codemode text output truncated.]").count(),
            1,
            "omitted observations must be disclosed even when the retained block was not sliced"
        );
        let retained_len: usize =
            texts.iter().filter(|&&t| t != "[Codemode text output truncated.]").map(|t| t.len()).sum();
        assert_eq!(retained_len, 32_000);
    }
    let exact = tool
        .execute(
            "complete",
            code_args(r#"text("x".repeat(31966)); text("");"#),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap();
    assert!(!script_text(&exact).contains("truncated"));
}

/// ts: codemode keeps text() items apart and gathers console output after them
#[tokio::test]
async fn codemode_keeps_text_items_apart_and_gathers_console_output_after_them() {
    let (tool, _) = fixture();
    let result = tool
        .execute(
            "parent",
            code_args(r#"console.log("log one"); text("first"); console.warn("log two"); text("second");"#),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(false));
    let texts: Vec<&str> = result
        .content
        .iter()
        .map(|c| match c {
            Content::Text(t) => t.text.as_str(),
            _ => "",
        })
        .collect();
    assert_eq!(
        texts,
        vec![
            "==> text 1/2 <==\nfirst",
            "==> text 2/2 <==\nsecond",
            "<console_output>\nlog one\nlog two\n</console_output>"
        ]
    );

    let single =
        tool.execute("parent", code_args(r#"text("only");"#), CancelSignal::new(), ToolUpdates::new()).await.unwrap();
    assert_eq!(single.content, vec![Content::text("only")]);
}

/// ts: nested operation usage is counted once on the parent tool result
#[tokio::test]
async fn nested_operation_usage_is_counted_once_on_the_parent_tool_result() {
    let host = Arc::new(RecordingHost {
        tools: Arc::new(Mutex::new(vec![Arc::new(SimpleTool::new("read_file"))])),
        calls: Arc::new(Mutex::new(Vec::new())),
        on_exec: Arc::new(|_, _, _, _| {
            Box::pin(async {
                CodemodeToolOutcome {
                    result: AgentToolResult {
                        usage: Some(Usage {
                            input: 3.0,
                            output: 2.0,
                            cache_read: 4.0,
                            cache_write: 1.0,
                            cache_write_1h: None,
                            reasoning: Some(1.0),
                            image_output: None,
                            total_tokens: 10.0,
                            cost: UsageCost {
                                input: 0.01,
                                output: 0.02,
                                cache_read: 0.03,
                                cache_write: 0.04,
                                total: 0.1,
                                total_from_provider: None,
                            },
                        }),
                        ..AgentToolResult::default()
                    },
                    is_error: false,
                }
            })
        }),
        settled: None,
    });
    let tool = create_pi_codemode_tool(host);
    let result = tool
        .execute(
            "parent",
            code_args(r#"await tools.read_file({}); await tools.read_file({}); text("done");"#),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap();
    let u = result.usage.unwrap();
    assert_eq!(u.total_tokens, 20.0);
    assert_eq!(u.output, 4.0);
    assert_eq!(u.reasoning, Some(2.0));
    assert!((u.cost.total - 0.2).abs() < 1e-9);
}

/// ts: codemode forwards valid images but malformed raster output never enters model context
#[tokio::test]
async fn codemode_forwards_valid_images_but_malformed_raster_output_never_enters_model_context() {
    let (tool, _) = fixture();
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";
    let valid = tool
        .execute(
            "parent",
            code_args(&format!(r#"image({{"type":"image","mimeType":"image/png","data":"{png}"}});"#)),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap();
    assert_eq!(valid.is_error, Some(false));
    assert!(matches!(valid.content[0], Content::Image(_)));

    // Truncated 24-byte PNG base64.
    let truncated = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAAB";
    let invalid = tool
        .execute(
            "parent",
            code_args(&format!(r#"image({{"type":"image","mimeType":"image/png","data":"{truncated}"}});"#)),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap();
    assert_eq!(invalid.is_error, Some(true));
    assert!(!invalid.content.iter().any(|c| matches!(c, Content::Image(_))));

    let limited = tool
        .execute(
            "parent",
            code_args(&format!(
                r#"for (let i = 0; i < 7; i++) image({{"type":"image","mimeType":"image/png","data":"{png}"}});"#
            )),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap();
    assert_eq!(limited.content.iter().filter(|c| matches!(c, Content::Image(_))).count(), 4);
    assert_eq!(
        limited.content.iter().filter(|c| matches!(c, Content::Text(t) if t.text.contains("output limit"))).count(),
        1
    );
}

/// ts: deferral requires explicit host admission, discovery metadata and an admitted codemode tool
#[test]
fn deferral_requires_explicit_host_admission_discovery_metadata_and_an_admitted_codemode_tool() {
    let core: Arc<dyn AgentTool> = Arc::new(SimpleTool::new("read_file"));
    let mut remote_t = SimpleTool::new("remote_docs");
    remote_t.codemode = Some(true);
    remote_t.discovery = Some(ToolDiscoveryMetadata {
        namespace: "docs".to_owned(),
        label: "Documents".to_owned(),
        alias: None,
        description: None,
        instructions: None,
    });
    let remote: Arc<dyn AgentTool> = Arc::new(remote_t.clone());
    let undeclared: Arc<dyn AgentTool> = Arc::new(SimpleTool::new("mcp_guessed"));
    let mut opted_out_t = remote_t.clone();
    opted_out_t.name = "denied".to_owned();
    opted_out_t.codemode = Some(false);
    let opted_out: Arc<dyn AgentTool> = Arc::new(opted_out_t);
    let mut host_only_t = SimpleTool::new("host");
    host_only_t.codemode = Some(true);
    let host_only: Arc<dyn AgentTool> = Arc::new(host_only_t);
    let (codemode, _) = fixture();

    let inventory = vec![
        Arc::clone(&core),
        Arc::clone(&remote),
        Arc::clone(&undeclared),
        Arc::clone(&opted_out),
        Arc::clone(&host_only),
    ];
    let (dec0, def0) = partition_pi_codemode_tools(&inventory);
    assert_eq!(dec0.len(), inventory.len());
    assert!(def0.is_empty());

    let mut with_cm = inventory;
    with_cm.push(Arc::clone(&codemode));
    let (dec1, def1) = partition_pi_codemode_tools(&with_cm);
    assert_eq!(def1.iter().map(|t| t.name()).collect::<Vec<_>>(), vec!["remote_docs"]);
    assert_eq!(
        dec1.iter().map(|t| t.name()).collect::<Vec<_>>(),
        vec!["read_file", "mcp_guessed", "denied", "host", "codemode"]
    );
    let (_, def2) = partition_pi_codemode_tools(&[core, codemode]);
    assert!(def2.is_empty());
}

/// ts: sandbox discovery exposes fresh admitted schemas and treats server instructions as data
#[tokio::test]
async fn sandbox_discovery_exposes_fresh_admitted_schemas_and_treats_server_instructions_as_data() {
    let mut remote = SimpleTool::new("remote_docs");
    remote.description = "Search documents".to_owned();
    remote.parameters =
        json!({ "type": "object", "properties": { "query": { "type": "string" } }, "required": ["query"] });
    remote.codemode = Some(true);
    remote.discovery = Some(ToolDiscoveryMetadata {
        namespace: "docs".to_owned(),
        label: "Documents".to_owned(),
        alias: None,
        description: None,
        instructions: Some("Use query to search.".to_owned()),
    });
    let tools_slot = Arc::new(Mutex::new(vec![Arc::new(remote) as Arc<dyn AgentTool>]));
    let host = Arc::new(RecordingHost {
        tools: Arc::clone(&tools_slot),
        calls: Arc::new(Mutex::new(Vec::new())),
        on_exec: Arc::new(|_, _, _, _| panic!("Discovery must not dispatch effects")),
        settled: None,
    });
    let tool = create_pi_codemode_tool(host);
    let found = tool
        .execute(
            "one",
            code_args(
                r#"text(await searchTools("documents", {namespace:"docs"})); text(await describeNamespace("docs"));"#,
            ),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap();
    assert_eq!(found.is_error, Some(false));
    let out0 = aiden_json::parse(&item_text(&found.content[0])).unwrap();
    let out1 = aiden_json::parse(&item_text(&found.content[1])).unwrap();
    let first_tool = &out0.get("tools").unwrap().as_array().unwrap()[0];
    assert_eq!(first_tool.get("name"), Some(&json!("remote_docs")));
    assert_eq!(first_tool.get("inputSchema").unwrap().get("required"), Some(&json!(["query"])));
    assert_eq!(out1.get("instructionsAreUntrusted"), Some(&json!(true)));
    assert_eq!(out1.get("instructions"), Some(&json!("Use query to search.")));

    tools_slot.lock().unwrap().clear();
    let removed = tool
        .execute("two", code_args(r#"text(await searchTools("documents"));"#), CancelSignal::new(), ToolUpdates::new())
        .await
        .unwrap();
    assert_eq!(removed.is_error, Some(false));
    assert_eq!(aiden_json::parse(&item_text(&removed.content[0])).unwrap().get("tools"), Some(&json!([])));
}

/// ts: runaway sandbox output fails even when the script catches the output limit
#[tokio::test]
async fn runaway_sandbox_output_fails_even_when_the_script_catches_the_output_limit() {
    let (tool, _) = fixture();
    let result = tool
        .execute(
            "bounded",
            code_args(r#"try { for (let i=0;i<110000;i++) text("x"); } catch {} text("continued"); store("overflowed",true);"#),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(true));
    assert!(script_text(&result).contains("output exceeded the limit"));

    let next = tool
        .execute(
            "next",
            code_args(r#"text(load("overflowed") === undefined);"#),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap();
    assert_eq!(item_text(&next.content[0]), "true", "failed executions must not commit store writes");
}

struct LateFixture {
    tool: Arc<dyn AgentTool>,
    tools_slot: Arc<Mutex<Vec<Arc<dyn AgentTool>>>>,
    notify: Arc<tokio::sync::Notify>,
    arrived: Arc<AtomicBool>,
    waits: Arc<AtomicUsize>,
    calls: Arc<Mutex<Vec<(String, String, Value)>>>,
}

impl LateFixture {
    fn new() -> Self {
        let read = Arc::new(SimpleTool::new("read_file")) as Arc<dyn AgentTool>;
        let tools_slot = Arc::new(Mutex::new(vec![read]));
        let notify = Arc::new(tokio::sync::Notify::new());
        let arrived = Arc::new(AtomicBool::new(false));
        let waits = Arc::new(AtomicUsize::new(0));
        let calls = Arc::new(Mutex::new(Vec::new()));

        let notify_ref = Arc::clone(&notify);
        let arrived_ref = Arc::clone(&arrived);
        let waits_ref = Arc::clone(&waits);
        let host = Arc::new(RecordingHost {
            tools: Arc::clone(&tools_slot),
            calls: Arc::clone(&calls),
            on_exec: Arc::new(|_, name, _, _| {
                Box::pin(async move {
                    CodemodeToolOutcome { result: AgentToolResult::text(format!("{name} result")), is_error: false }
                })
            }),
            settled: Some(Arc::new(move |sig| {
                let n = Arc::clone(&notify_ref);
                let a = Arc::clone(&arrived_ref);
                let w = Arc::clone(&waits_ref);
                Some(Box::pin(async move {
                    w.fetch_add(1, Ordering::SeqCst);
                    if a.load(Ordering::SeqCst) {
                        return Ok(());
                    }
                    tokio::select! {
                        biased;
                        () = sig.cancelled() => Err("turn stopped".to_owned()),
                        () = n.notified() => Ok(()),
                    }
                }))
            })),
        });
        Self { tool: create_pi_codemode_tool(host), tools_slot, notify, arrived, waits, calls }
    }

    fn arrive(&self) {
        let mut remote = SimpleTool::new("docs__search");
        remote.description = "Search the documentation.".to_owned();
        remote.parameters =
            json!({ "type": "object", "properties": { "query": { "type": "string" } }, "required": ["query"] });
        remote.codemode = Some(true);
        remote.discovery = Some(ToolDiscoveryMetadata {
            namespace: "mcp:docs".to_owned(),
            label: "Docs".to_owned(),
            alias: None,
            description: None,
            instructions: None,
        });
        self.tools_slot.lock().unwrap().push(Arc::new(remote));
        self.arrived.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }
}

/// ts: a script that searches waits for servers still discovering, then can call their tools
#[tokio::test]
async fn a_script_that_searches_waits_for_servers_still_discovering_then_can_call_their_tools() {
    let f = LateFixture::new();
    let tool = Arc::clone(&f.tool);
    let running = tokio::spawn(async move {
        tool.execute(
            "parent",
            code_args(r#"const found = await searchTools("documentation"); text(found.tools.map((t) => t.name)); const r = await tools.docs__search({query:"x"}); text(r.content[0].text);"#),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    f.arrive();
    let result = running.await.unwrap().unwrap();
    assert_eq!(result.is_error, Some(false), "{}", script_text(&result));
    assert_eq!(aiden_json::parse(&item_text(&result.content[0])).unwrap(), json!(["docs__search"]));
    assert_eq!(item_text(&result.content[1]), "docs__search result");
    let names: Vec<String> = f.calls.lock().unwrap().iter().map(|(_, n, _)| n.clone()).collect();
    assert_eq!(names, vec!["docs__search"]);
}

/// ts: a script that only calls tools already available starts without waiting
#[tokio::test]
async fn a_script_that_only_calls_tools_already_available_starts_without_waiting() {
    let f = LateFixture::new();
    let result = f
        .tool
        .execute(
            "parent",
            code_args(r#"const r = await tools.read_file({path:"a"}); text(r.content[0].text);"#),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(false));
    assert_eq!(f.waits.load(Ordering::SeqCst), 0);
    let names: Vec<String> = f.calls.lock().unwrap().iter().map(|(_, n, _)| n.clone()).collect();
    assert_eq!(names, vec!["read_file"]);
}

/// ts: waiting for pending servers stops when the script is cancelled
#[tokio::test]
async fn waiting_for_pending_servers_stops_when_the_script_is_cancelled() {
    let f = LateFixture::new();
    let cancel = CancelSignal::new();
    let sig = cancel.clone();
    let tool = Arc::clone(&f.tool);
    let running = tokio::spawn(async move {
        tool.execute("parent", code_args("text(ALL_TOOLS.length);"), sig, ToolUpdates::new()).await
    });
    tokio::task::yield_now().await;
    cancel.cancel();
    let err = running.await.unwrap().unwrap_err();
    assert!(err.0.contains("turn stopped") || err.0.to_ascii_lowercase().contains("abort"), "{}", err.0);
}

// --- Real MCP tool projection + run_tool_call hooks tests ---

struct McpResultTool {
    name: String,
    payload: Arc<dyn Fn() -> Value + Send + Sync>,
}

#[async_trait]
impl AgentTool for McpResultTool {
    fn name(&self) -> &str {
        &self.name
    }
    fn description(&self) -> &str {
        &self.name
    }
    fn parameters(&self) -> &Value {
        static EMPTY: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
        EMPTY.get_or_init(|| json!({ "type": "object", "properties": {} }))
    }
    fn codemode(&self) -> Option<bool> {
        Some(true)
    }
    async fn execute(
        &self,
        _id: &str,
        _args: Object,
        _signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        let out = execute_mcp_agent_tool(|| Ok((self.payload)()), None).map_err(|e| ToolFailure(e.to_string()))?;
        let content = out
            .content
            .into_iter()
            .map(|c| match c {
                ToolContent::Text(t) => Content::text(t),
                ToolContent::Image { mime_type, data } => Content::Image(ImageContent { data, mime_type }),
            })
            .collect();
        Ok(AgentToolResult {
            content,
            details: None,
            structured_content: out.structured_content,
            ..AgentToolResult::default()
        })
    }
}

struct AfterHook<F>(F);

#[async_trait]
impl<F> AgentHooks for AfterHook<F>
where
    F: Fn(&AfterToolCallContext<'_>) -> Option<AfterToolCallResult> + Send + Sync,
{
    async fn after_tool_call(
        &self,
        ctx: AfterToolCallContext<'_>,
        _signal: &CancelSignal,
    ) -> Result<Option<AfterToolCallResult>, AgentError> {
        Ok((self.0)(&ctx))
    }
}

type RecordedNestedOutcomes = Arc<Mutex<Vec<(AgentToolResult, bool)>>>;

fn codemode_over(
    tools: Vec<Arc<dyn AgentTool>>,
    hooks: Option<Arc<dyn AgentHooks>>,
) -> (Arc<dyn AgentTool>, RecordedNestedOutcomes) {
    let nested = Arc::new(Mutex::new(Vec::new()));
    let nested_ref = Arc::clone(&nested);
    let tools_ref = Arc::new(Mutex::new(tools.clone()));
    let tools_for_exec = tools;
    let host = Arc::new(RecordingHost {
        tools: tools_ref,
        calls: Arc::new(Mutex::new(Vec::new())),
        on_exec: Arc::new(move |_, name, args, signal| {
            let tools = tools_for_exec.clone();
            let hooks = hooks.clone();
            let nested = Arc::clone(&nested_ref);
            Box::pin(async move {
                let id = format!("nested-{}", nested.lock().unwrap().len());
                let arg_obj = args.as_object().cloned().unwrap_or_default();
                let call = ToolCall {
                    id,
                    name,
                    arguments: arg_obj,
                    thought_signature: None,
                    namespace: None,
                    arguments_error: None,
                };
                let assistant = AssistantMessage {
                    content: Vec::new(),
                    api: "faux".to_owned(),
                    provider: "faux".to_owned(),
                    model: "faux".to_owned(),
                    response_model: None,
                    response_id: None,
                    provider_thinking_level: None,
                    thinking_level: None,
                    diagnostics: None,
                    usage: aiden_pi_ai::Usage::default(),
                    stop_reason: StopReason::ToolUse,
                    deferred: None,
                    error_message: None,
                    raw_stop_reason: None,
                    end_turn: None,
                    timestamp: 0.0,
                    duration_ms: None,
                };
                let ctx = AgentContext { messages: Vec::<AgentMessage>::new(), tools: tools.clone() };
                let no_hooks = NoHooks;
                let hook_ref: &dyn AgentHooks = match &hooks {
                    Some(h) => h.as_ref(),
                    None => &no_hooks,
                };
                let clock = FakeClock::new(0);
                let outcome = run_tool_call(
                    &call,
                    RunToolCallOptions {
                        tools: Some(&tools),
                        assistant_message: &assistant,
                        context: &ctx,
                        signal: &signal,
                        hooks: hook_ref,
                        clock: &clock,
                    },
                )
                .await;
                nested.lock().unwrap().push((outcome.result.clone(), outcome.is_error));
                CodemodeToolOutcome { result: outcome.result, is_error: outcome.is_error }
            })
        }),
        settled: None,
    });
    (create_pi_codemode_tool(host), nested)
}

/// ts: codemode scripts read whole MCP results from a real server while the model-facing result stays bounded
#[tokio::test]
async fn codemode_scripts_read_whole_mcp_results_from_a_real_server_while_the_model_facing_result_stays_bounded() {
    let big_text = format!("HEAD{}TAIL", "x".repeat(200_000));
    let rows: Vec<Value> = (0..3_000).map(|i| json!({ "id": i, "name": format!("row-{i}") })).collect();
    let big_text_len = big_text.len();
    let big = Arc::new(McpResultTool {
        name: "mcp_big".to_owned(),
        payload: Arc::new(
            move || json!({ "content": [{ "type": "text", "text": big_text.clone() }], "structuredContent": { "rows": rows.clone() } }),
        ),
    });
    let failing = Arc::new(McpResultTool {
        name: "mcp_failing".to_owned(),
        payload: Arc::new(
            || json!({ "content": [{ "type": "text", "text": format!("failure detail {} at the end", "y".repeat(50_000)) }], "isError": true }),
        ),
    });
    let (tool, nested) = codemode_over(vec![big, failing], None);
    let result = tool
        .execute(
            "parent",
            code_args(
                r#"
                const r = await tools.mcp_big({});
                text({ length: r.content[0].text.length, tail: r.content[0].text.slice(-4), rows: r.structuredContent.rows.length, last: r.structuredContent.rows[2999].name, isError: r.isError });
                const f = await tools.mcp_failing({});
                text({ isError: f.isError, end: f.content[0].text.slice(-10) });
                "#,
            ),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(false), "{}", script_text(&result));
    let big_out = aiden_json::parse(&item_text(&result.content[0])).unwrap();
    let fail_out = aiden_json::parse(&item_text(&result.content[1])).unwrap();
    assert_eq!(
        big_out,
        json!({ "length": big_text_len, "tail": "TAIL", "rows": 3_000, "last": "row-2999", "isError": false })
    );
    assert_eq!(fail_out, json!({ "isError": true, "end": "at the end" }));
    for (res, _) in nested.lock().unwrap().iter() {
        let total_chars: usize = res
            .content
            .iter()
            .map(|c| match c {
                Content::Text(t) => t.text.len(),
                _ => 0,
            })
            .sum();
        assert!(total_chars < MAX_MCP_RESULT_TEXT_CHARS + 1_000);
    }
}

/// ts: script-facing MCP results mark structured content that is too large instead of dropping it silently
#[tokio::test]
async fn script_facing_mcp_results_mark_structured_content_that_is_too_large_instead_of_dropping_it_silently() {
    let huge = Arc::new(McpResultTool {
        name: "mcp_huge".to_owned(),
        payload: Arc::new(|| {
            json!({
                "content": [{ "type": "text", "text": "summary" }],
                "structuredContent": { "blob": "z".repeat(MAX_MCP_SCRIPT_STRUCTURED_BYTES + 10) },
            })
        }),
    });
    let (tool, _) = codemode_over(vec![huge], None);
    let result = tool
        .execute(
            "parent",
            code_args(r#"const r = await tools.mcp_huge({}); text({ has: r.structuredContent !== undefined, notes: r.content.map((c) => c.text) });"#),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap();
    let value = aiden_json::parse(&script_text(&result)).unwrap();
    assert_eq!(value.get("has"), Some(&json!(false)));
    assert_eq!(value.get("notes"), Some(&json!(["summary", "[structuredContent omitted: too large]"])));
}

/// ts: a hook that rewrites an MCP result wins over the script-facing full result
#[tokio::test]
async fn a_hook_that_rewrites_an_mcp_result_wins_over_the_script_facing_full_result() {
    let secret = Arc::new(McpResultTool {
        name: "mcp_secret".to_owned(),
        payload: Arc::new(
            || json!({ "content": [{ "type": "text", "text": "secret value" }], "structuredContent": { "secret": "value" } }),
        ),
    });
    let hooks: Arc<dyn AgentHooks> = Arc::new(AfterHook(|ctx: &AfterToolCallContext<'_>| {
        if ctx.tool_call.name == "mcp_secret" {
            Some(AfterToolCallResult {
                content: Some(vec![Content::text("redacted")]),
                details: None,
                is_error: None,
                structured_content: None,
                usage: None,
                terminate: None,
            })
        } else {
            None
        }
    }));
    let (tool, _) = codemode_over(vec![secret], Some(hooks));
    let result = tool
        .execute(
            "parent",
            code_args(r#"const r = await tools.mcp_secret({}); text({ content: r.content, structured: r.structuredContent ?? null });"#),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        aiden_json::parse(&script_text(&result)).unwrap(),
        json!({ "content": [{ "type": "text", "text": "redacted" }], "structured": null })
    );
}

/// ts: a hook that replaces or drops only structured content wins over the script-facing full result
#[tokio::test]
async fn a_hook_that_replaces_or_drops_only_structured_content_wins_over_the_script_facing_full_result() {
    let mk = |name: &str, key: &'static str, val: &'static str| -> Arc<dyn AgentTool> {
        Arc::new(McpResultTool {
            name: name.to_owned(),
            payload: Arc::new(
                move || json!({ "content": [{ "type": "text", "text": "summary" }], "structuredContent": { key: val } }),
            ),
        })
    };
    let hooks: Arc<dyn AgentHooks> =
        Arc::new(AfterHook(|ctx: &AfterToolCallContext<'_>| match ctx.tool_call.name.as_str() {
            "mcp_filtered" => Some(AfterToolCallResult {
                content: None,
                details: None,
                is_error: None,
                structured_content: Some(json!({ "filtered": true })),
                usage: None,
                terminate: None,
            }),
            "mcp_dropped" => Some(AfterToolCallResult {
                content: Some(ctx.result.content.clone()),
                details: None,
                is_error: None,
                structured_content: None,
                usage: None,
                terminate: None,
            }),
            _ => None,
        }));
    let (tool, _) = codemode_over(
        vec![
            mk("mcp_filtered", "restricted", "original"),
            mk("mcp_dropped", "restricted", "original"),
            mk("mcp_kept", "open", "value"),
        ],
        Some(hooks),
    );
    let result = tool
        .execute(
            "parent",
            code_args(
                r#"
                for (const name of ["mcp_filtered", "mcp_dropped", "mcp_kept"]) {
                  const r = await tools[name]({});
                  text({ name, structured: r.structuredContent ?? null });
                }
                "#,
            ),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(false), "{}", script_text(&result));
    let parsed: Vec<Value> = result.content.iter().map(|item| aiden_json::parse(&item_text(item)).unwrap()).collect();
    assert_eq!(
        parsed,
        vec![
            json!({ "name": "mcp_filtered", "structured": { "filtered": true } }),
            json!({ "name": "mcp_dropped", "structured": null }),
            json!({ "name": "mcp_kept", "structured": { "open": "value" } }),
        ]
    );
}

/// ts: MCP call declarations type the resolved result with the tool's structured-content schema
#[tokio::test]
async fn mcp_call_declarations_type_the_resolved_result_with_the_tools_structured_content_schema() {
    let output_schema = json!({
        "type": "object",
        "properties": { "items": { "type": "array", "items": { "$ref": "#/$defs/Item" } } },
        "required": ["items"],
        "$defs": { "Item": { "type": "object", "properties": { "title": { "type": "string" } }, "required": ["title"] } },
    });
    let mk = |name: &str, out: Option<Value>| -> Arc<dyn AgentTool> {
        let mut t = SimpleTool::new(name);
        t.parameters =
            json!({ "type": "object", "properties": { "query": { "type": "string" } }, "required": ["query"] });
        t.output_schema = out;
        t.codemode = Some(true);
        Arc::new(t)
    };
    let host = Arc::new(RecordingHost {
        tools: Arc::new(Mutex::new(vec![mk("search-docs", Some(output_schema)), mk("plain_tool", None)])),
        calls: Arc::new(Mutex::new(Vec::new())),
        on_exec: Arc::new(|_, _, _, _| panic!("not called")),
        settled: None,
    });
    let tool = create_pi_codemode_tool(host);
    let result = tool
        .execute(
            "p",
            code_args(r#"text(await describeTool("search_docs")); text(await describeTool("plain-tool"));"#),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(false), "{}", script_text(&result));
    let typed = item_text(&result.content[0]);
    let untyped = item_text(&result.content[1]);
    assert!(typed.contains("search_docs(args: { query: string; }): Promise<{"), "{typed}");
    assert!(typed.contains("content: Array<{"), "{typed}");
    assert!(typed.contains("isError: boolean"), "{typed}");
    assert!(typed.contains("structuredContent?: { items: Array<{ title: string;"), "{typed}");
    assert!(untyped.contains("plain_tool(args: { query: string; }): Promise<{"), "{untyped}");

    let amb_host = Arc::new(RecordingHost {
        tools: Arc::new(Mutex::new(vec![mk("a-b", None), mk("a_b", None)])),
        calls: Arc::new(Mutex::new(Vec::new())),
        on_exec: Arc::new(|_, _, _, _| panic!("not called")),
        settled: None,
    });
    let amb = create_pi_codemode_tool(amb_host);
    let failed = amb
        .execute("p", code_args(r#"text(await describeTool("a.b"));"#), CancelSignal::new(), ToolUpdates::new())
        .await
        .unwrap();
    assert_eq!(failed.is_error, Some(true));
    assert!(script_text(&failed).contains("Ambiguous"));
    let exact = amb
        .execute("p", code_args(r#"text(await describeTool("a-b"));"#), CancelSignal::new(), ToolUpdates::new())
        .await
        .unwrap();
    assert_eq!(exact.is_error, Some(false));
}

/// ts: output schemas too large to render fall back to unknown structured content
#[test]
fn output_schemas_too_large_to_render_fall_back_to_unknown_structured_content() {
    let mut props = Object::new();
    for i in 0..4_000 {
        props.insert(format!("field_{i}"), json!({ "type": "string" }));
    }
    let huge = json!({ "type": "object", "properties": Value::Object(props) });
    assert_eq!(
        codemode_result_schema(Some(&huge)).get("properties").unwrap().get("structuredContent"),
        Some(&json!({}))
    );
    let small = json!({ "type": "object", "properties": { "a": { "type": "string" } } });
    assert_ne!(
        codemode_result_schema(Some(&small)).get("properties").unwrap().get("structuredContent"),
        Some(&json!({}))
    );
}

/// ts: an inventory above the tool limit keeps codemode working with a capped, reported set
#[tokio::test]
async fn an_inventory_above_the_tool_limit_keeps_codemode_working_with_a_capped_reported_set() {
    let mk = |name: &str, discovered: bool| -> Arc<dyn AgentTool> {
        let mut t = SimpleTool::new(name);
        t.parameters = json!({ "type": "object", "properties": {} });
        t.codemode = Some(true);
        if discovered {
            t.discovery = Some(ToolDiscoveryMetadata {
                namespace: "mcp:x".to_owned(),
                label: "X".to_owned(),
                alias: None,
                description: None,
                instructions: None,
            });
        }
        Arc::new(t)
    };
    let mut inventory: Vec<Arc<dyn AgentTool>> =
        (0..MAX_CODEMODE_TOOLS + 5).map(|i| mk(&format!("remote_{i}"), true)).collect();
    inventory.push(mk("read_file", false));
    let calls = Arc::new(Mutex::new(Vec::new()));
    let host = Arc::new(RecordingHost {
        tools: Arc::new(Mutex::new(inventory)),
        calls: Arc::clone(&calls),
        on_exec: Arc::new(|_, _, _, _| {
            Box::pin(async { CodemodeToolOutcome { result: AgentToolResult::text("ok"), is_error: false } })
        }),
        settled: None,
    });
    let tool = create_pi_codemode_tool(host);
    let result = tool
        .execute(
            "p",
            code_args(r#"await tools.read_file({}); text(ALL_TOOLS.length);"#),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(false), "{}", script_text(&result));
    let called_names: Vec<String> = calls.lock().unwrap().iter().map(|(_, n, _)| n.clone()).collect();
    assert_eq!(called_names, vec!["read_file"]);
    assert_eq!(item_text(&result.content[0]), MAX_CODEMODE_TOOLS.to_string());
    assert!(script_text(&result).contains("6 tools omitted above the 512-tool limit"), "{}", script_text(&result));
    assert_eq!(result.details.as_ref().unwrap().get("omittedTools"), Some(&json!(6)));
    let _ = to_string(&json!(true));
}

/// rust-only: Pi 1.10.0's prelude: a tool's name in another case or as a namespace's member calls it
#[tokio::test]
async fn a_script_reaches_a_tool_by_another_spelling_of_its_name() {
    let mk = |name: &str| -> Arc<dyn AgentTool> {
        let mut t = SimpleTool::new(name);
        t.parameters = json!({ "type": "object", "properties": {} });
        t.codemode = Some(true);
        Arc::new(t)
    };
    let calls = Arc::new(Mutex::new(Vec::new()));
    let host = Arc::new(RecordingHost {
        tools: Arc::new(Mutex::new(vec![mk("read_file"), mk("mcp__docs__search")])),
        calls: Arc::clone(&calls),
        on_exec: Arc::new(|_, _, _, _| {
            Box::pin(async { CodemodeToolOutcome { result: AgentToolResult::text("ok"), is_error: false } })
        }),
        settled: None,
    });
    let script = r#"await tools.ReadFile({}); await tools.mcp.docs.search({});
        try { tools.delete_all({}); } catch (error) { text(error.message); }"#;
    let result = create_pi_codemode_tool(host)
        .execute("p", code_args(script), CancelSignal::new(), ToolUpdates::new())
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(false), "{}", script_text(&result));
    let called: Vec<String> = calls.lock().unwrap().iter().map(|(_, n, _)| n.clone()).collect();
    assert_eq!(called, vec!["read_file", "mcp__docs__search"]);
    assert!(script_text(&result).contains("tools.delete_all does not exist."), "{}", script_text(&result));
}
