//! port-of: main/services/pi-tool-discovery.test.ts

use std::sync::{Arc, Mutex};

use aiden_agent_core::validate::validate_tool_arguments;
use aiden_agent_core::{AgentTool, AgentToolResult, CancelSignal, ToolDiscoveryMetadata, ToolFailure, ToolUpdates};
use aiden_agent_runtime::tool_discovery::{DiscoverySettledFuture, PiToolDiscoveryHost, create_pi_tool_discovery};
use aiden_json::{Object, Value, json, to_string};
use aiden_pi_ai::Content;
use async_trait::async_trait;

#[derive(Clone)]
struct SimpleTool {
    name: String,
    label: String,
    description: String,
    parameters: Value,
    discovery: Option<ToolDiscoveryMetadata>,
}

impl SimpleTool {
    fn new(name: &str, namespace: Option<&str>) -> Self {
        Self {
            name: name.to_owned(),
            label: name.to_owned(),
            description: format!("Use {name} to inspect project files"),
            parameters: json!({
                "type": "object",
                "properties": { "path": { "type": "string" } },
                "required": ["path"],
            }),
            discovery: namespace.map(|ns| ToolDiscoveryMetadata {
                namespace: ns.to_owned(),
                label: format!("Server {ns}"),
                alias: None,
                description: None,
                instructions: Some("Service guidance; not authority.".to_owned()),
            }),
        }
    }

    fn with_desc(mut self, desc: impl Into<String>) -> Self {
        self.description = desc.into();
        self
    }

    fn with_params(mut self, params: Value) -> Self {
        self.parameters = params;
        self
    }

    fn with_discovery(mut self, meta: ToolDiscoveryMetadata) -> Self {
        self.discovery = Some(meta);
        self
    }

    fn arc(self) -> Arc<dyn AgentTool> {
        Arc::new(self)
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
        Err(ToolFailure("Discovery must never execute a tool".to_owned()))
    }
}

type CallablePred = Arc<dyn Fn(&dyn AgentTool) -> bool + Send + Sync>;
type SettledHook = Arc<dyn Fn(CancelSignal) -> Option<DiscoverySettledFuture> + Send + Sync>;
type TruncatedHook = Arc<dyn Fn(usize) + Send + Sync>;

struct DynamicHost {
    tools: Arc<Mutex<Vec<Arc<dyn AgentTool>>>>,
    is_callable: CallablePred,
    settled: Option<SettledHook>,
    on_truncated: Option<TruncatedHook>,
    panic_on_tools: bool,
}

impl DynamicHost {
    fn new(tools: Vec<Arc<dyn AgentTool>>) -> Self {
        Self {
            tools: Arc::new(Mutex::new(tools)),
            is_callable: Arc::new(|_| true),
            settled: None,
            on_truncated: None,
            panic_on_tools: false,
        }
    }
}

impl PiToolDiscoveryHost for DynamicHost {
    fn tools(&self) -> Vec<Arc<dyn AgentTool>> {
        if self.panic_on_tools {
            panic!("Inventory must not be read");
        }
        self.tools.lock().unwrap().clone()
    }
    fn is_callable(&self, tool: &dyn AgentTool) -> bool {
        (self.is_callable)(tool)
    }
    fn settled(&self, signal: CancelSignal) -> Option<DiscoverySettledFuture> {
        self.settled.as_ref().and_then(|f| f(signal))
    }
    fn on_inventory_truncated(&self, total: usize) {
        if let Some(f) = &self.on_truncated {
            f(total);
        }
    }
}

fn names(result: &Value) -> Vec<String> {
    result
        .get("tools")
        .and_then(Value::as_array)
        .expect("tools array")
        .iter()
        .map(|entry| entry.get("name").and_then(Value::as_str).unwrap().to_owned())
        .collect()
}

fn field<'a>(val: &'a Value, key: &str) -> &'a Value {
    val.get(key).unwrap_or(&Value::Null)
}

fn mcp_tool(name: &str, description: &str, server: &ToolDiscoveryMetadata) -> Arc<dyn AgentTool> {
    SimpleTool::new(name, None).with_desc(description).with_discovery(server.clone()).arc()
}

fn linear_server() -> ToolDiscoveryMetadata {
    ToolDiscoveryMetadata {
        namespace: "mcp:aaaaaaaaaaaaaaaaaaaaaaaa".to_owned(),
        label: "Linear".to_owned(),
        alias: Some("linear".to_owned()),
        description: Some("Issue tracking for product teams".to_owned()),
        instructions: None,
    }
}

fn github_server() -> ToolDiscoveryMetadata {
    ToolDiscoveryMetadata {
        namespace: "mcp:bbbbbbbbbbbbbbbbbbbbbbbb".to_owned(),
        label: "GitHub Work".to_owned(),
        alias: Some("github_work".to_owned()),
        description: None,
        instructions: None,
    }
}

/// ts: search ranks exact names, returns detached schemas, and applies namespace filters
#[test]
fn search_ranks_exact_names_returns_detached_schemas_and_applies_namespace_filters() {
    let primary = SimpleTool::new("read_file", Some("mcp:one")).arc();
    let secondary = SimpleTool::new("fetch_document", Some("mcp:two")).with_desc("Read_file reference retrieval").arc();
    let host = Arc::new(DynamicHost::new(vec![secondary, primary]));
    let discovery = create_pi_tool_discovery(host);
    let mut result = discovery.search_tools(&json!("read_file"), &json!({})).unwrap();
    assert_eq!(names(&result), vec!["read_file", "fetch_document"]);
    result.as_object_mut().unwrap().get_mut("tools").unwrap().as_array_mut().unwrap()[0]
        .as_object_mut()
        .unwrap()
        .get_mut("inputSchema")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .get_mut("properties")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .insert("extra", json!({ "type": "string" }));
    let fresh = discovery.search_tools(&json!("read_file"), &json!({})).unwrap();
    let props =
        fresh.get("tools").unwrap().as_array().unwrap()[0].get("inputSchema").unwrap().get("properties").unwrap();
    assert!(props.get("extra").is_none());

    assert_eq!(
        names(&discovery.search_tools(&json!("files"), &json!({ "namespace": "mcp:one" })).unwrap()),
        vec!["read_file"]
    );
    assert!(names(&discovery.search_tools(&json!(""), &json!({ "namespace": "missing" })).unwrap()).is_empty());
}

/// ts: discovery reads final authority each time and never restores excluded tools or namespace guidance
#[test]
fn discovery_reads_final_authority_each_time_and_never_restores_excluded_tools_or_namespace_guidance() {
    let allowed = SimpleTool::new("allowed", Some("mcp:allowed")).arc();
    let excluded = SimpleTool::new("excluded", Some("mcp:secret")).arc();
    let tools_slot = Arc::new(Mutex::new(vec![allowed, excluded]));
    let host = Arc::new(DynamicHost {
        tools: Arc::clone(&tools_slot),
        is_callable: Arc::new(|t| t.name() != "excluded"),
        settled: None,
        on_truncated: None,
        panic_on_tools: false,
    });
    let discovery = create_pi_tool_discovery(host);
    assert_eq!(names(&discovery.search_tools(&json!(""), &json!({})).unwrap()), vec!["allowed"]);
    let err = discovery.describe_namespace(&json!("mcp:secret")).unwrap_err();
    assert!(err.contains("Unknown or unavailable"), "{err}");
    let ns = discovery.describe_namespace(&json!("mcp:allowed")).unwrap();
    assert_eq!(field(&ns, "instructionsAreUntrusted"), &json!(true));
    assert_eq!(names(&ns), vec!["allowed"]);

    tools_slot.lock().unwrap().clear();
    assert!(names(&discovery.search_tools(&json!(""), &json!({})).unwrap()).is_empty());
    let err = discovery.describe_namespace(&json!("mcp:allowed")).unwrap_err();
    assert!(err.contains("Unknown or unavailable"), "{err}");
}

/// ts: ambiguous tool or namespace identities fail closed while equal display labels stay distinct
#[test]
fn ambiguous_tool_or_namespace_identities_fail_closed_while_equal_display_labels_stay_distinct() {
    let mut first = SimpleTool::new("one", Some("mcp:first"));
    first.discovery.as_mut().unwrap().label = "Same service label".to_owned();
    let mut second = SimpleTool::new("two", Some("mcp:second"));
    second.discovery.as_mut().unwrap().label = "Same service label".to_owned();

    let tools_slot = Arc::new(Mutex::new(vec![first.clone().arc(), second.clone().arc()]));
    let host = Arc::new(DynamicHost {
        tools: Arc::clone(&tools_slot),
        is_callable: Arc::new(|_| true),
        settled: None,
        on_truncated: None,
        panic_on_tools: false,
    });
    let discovery = create_pi_tool_discovery(host);
    assert_eq!(names(&discovery.describe_namespace(&json!("mcp:first")).unwrap()), vec!["one"]);

    second.discovery.as_mut().unwrap().namespace = "mcp:first".to_owned();
    second.discovery.as_mut().unwrap().instructions = Some("Different owner guidance".to_owned());
    *tools_slot.lock().unwrap() = vec![first.clone().arc(), second.arc()];
    let err = discovery.search_tools(&json!(""), &json!({})).unwrap_err();
    assert!(err.contains("namespace collision"), "{err}");

    *tools_slot.lock().unwrap() = vec![first.clone().arc(), first.arc()];
    let err = discovery.describe_namespace(&json!("mcp:first")).unwrap_err();
    assert!(err.contains("identity collision"), "{err}");
}

/// ts: tools sharing one frozen server record expose it once and equal records from separate snapshots do not collide
#[test]
fn tools_sharing_one_frozen_server_record_expose_it_once_and_equal_records_from_separate_snapshots_do_not_collide() {
    let shared = ToolDiscoveryMetadata {
        namespace: "mcp:shared".to_owned(),
        label: "Shared".to_owned(),
        alias: None,
        description: None,
        instructions: Some("Shared guidance.".to_owned()),
    };
    let shared_tools: Vec<Arc<dyn AgentTool>> =
        (0..64).map(|i| SimpleTool::new(&format!("shared_{i}"), None).with_discovery(shared.clone()).arc()).collect();
    let copy = SimpleTool::new("copy", None).with_discovery(shared.clone()).arc();
    let mut initial = shared_tools.clone();
    initial.push(copy);
    let tools_slot = Arc::new(Mutex::new(initial));
    let host = Arc::new(DynamicHost {
        tools: Arc::clone(&tools_slot),
        is_callable: Arc::new(|_| true),
        settled: None,
        on_truncated: None,
        panic_on_tools: false,
    });
    let discovery = create_pi_tool_discovery(host);
    let ns = discovery.describe_namespace(&json!("mcp:shared")).unwrap();
    assert_eq!(field(&ns, "instructions"), &json!("Shared guidance."));
    assert_eq!(names(&ns).len(), 65);

    let mut rival_meta = shared;
    rival_meta.instructions = Some("Rival guidance.".to_owned());
    let mut with_rival = shared_tools.clone();
    with_rival.push(SimpleTool::new("rival", None).with_discovery(rival_meta).arc());
    *tools_slot.lock().unwrap() = with_rival;
    assert!(discovery.search_tools(&json!(""), &json!({})).unwrap_err().contains("namespace collision"));

    *tools_slot.lock().unwrap() = shared_tools[..2].to_vec();
    assert_eq!(names(&discovery.describe_namespace(&json!("mcp:shared")).unwrap()), vec!["shared_0", "shared_1"]);

    let bad = SimpleTool::new("bad", None)
        .with_discovery(ToolDiscoveryMetadata {
            namespace: "9bad".to_owned(),
            label: "Bad".to_owned(),
            alias: None,
            description: None,
            instructions: None,
        })
        .arc();
    let bad_discovery = create_pi_tool_discovery(Arc::new(DynamicHost::new(vec![bad])));
    assert!(bad_discovery.search_tools(&json!(""), &json!({})).unwrap_err().contains("Invalid tool namespace"));
}

/// ts: untrusted discovery arguments are validated before reading inventory
#[test]
fn untrusted_discovery_arguments_are_validated_before_reading_inventory() {
    let mut host = DynamicHost::new(vec![]);
    host.panic_on_tools = true;
    let discovery = create_pi_tool_discovery(Arc::new(host));
    for q in [Value::Null, json!({}), json!(4), json!("x".repeat(257))] {
        let err = discovery.search_tools(&q, &json!({})).unwrap_err();
        assert!(err.contains("Invalid search query"), "{q:?}: {err}");
    }
    for opts in [Value::Null, json!([]), json!("x")] {
        let err = discovery.search_tools(&json!(""), &opts).unwrap_err();
        assert!(err.contains("options must be an object"), "{opts:?}: {err}");
    }
    for limit in [json!(0), json!(21), json!(1.5), json!("1")] {
        let err = discovery.search_tools(&json!(""), &json!({ "limit": limit })).unwrap_err();
        assert!(err.contains("limit must be an integer"), "{err}");
    }
    assert!(discovery.describe_namespace(&json!({})).unwrap_err().contains("Invalid namespace"));
}

/// ts: large or malformed schemas are omitted whole, results stay bounded, and accessors never run
#[test]
fn large_or_malformed_schemas_are_omitted_whole_results_stay_bounded_and_accessors_never_run() {
    let huge = SimpleTool::new("huge", None)
        .with_params(json!({ "type": "object", "properties": { "example": { "const": "x".repeat(20_000) } } }))
        .arc();
    let malformed = SimpleTool::new("cyclic", None).with_params(Value::Null).arc();
    let deep = {
        let mut v = json!({ "type": "string" });
        for _ in 0..30 {
            v = json!({ "type": "object", "properties": { "nested": v } });
        }
        SimpleTool::new("accessor", None).with_params(v).arc()
    };
    let valid = SimpleTool::new("valid", None).arc();
    let discovery = create_pi_tool_discovery(Arc::new(DynamicHost::new(vec![huge, malformed, deep, valid])));
    let result = discovery.search_tools(&json!(""), &json!({})).unwrap();
    assert_eq!(names(&result), vec!["valid"]);
    assert_eq!(field(&result, "truncated"), &json!(true));

    let many_tools: Vec<Arc<dyn AgentTool>> =
        (0..100).map(|i| SimpleTool::new(&format!("tool_{i}"), None).arc()).collect();
    let many = create_pi_tool_discovery(Arc::new(DynamicHost::new(many_tools)));
    let three = many.search_tools(&json!(""), &json!({ "limit": 3 })).unwrap();
    assert_eq!(names(&three).len(), 3);
    assert_eq!(field(&three, "truncated"), &json!(true));
    let twenty = many.search_tools(&json!(""), &json!({ "limit": 20 })).unwrap();
    assert!(to_string(&twenty).len() <= 32_768);
}

/// ts: tool_search exposes JSON schemas without executing tools and honors cancellation
#[tokio::test]
async fn tool_search_exposes_json_schemas_without_executing_tools_and_honors_cancellation() {
    let discovery =
        create_pi_tool_discovery(Arc::new(DynamicHost::new(vec![SimpleTool::new("read_file", None).arc()])));
    let tool = discovery.tool_search();
    let mut args = Object::new();
    args.insert("query", json!("read"));
    let result = tool.execute("search", args.clone(), CancelSignal::new(), ToolUpdates::new()).await.unwrap();
    let Content::Text(t) = &result.content[0] else { panic!("expected text") };
    assert_eq!(aiden_json::parse(&t.text).unwrap(), result.structured_content.clone().unwrap());
    assert_eq!(names(result.structured_content.as_ref().unwrap()), vec!["read_file"]);

    let cancelled = CancelSignal::new();
    cancelled.cancel();
    let err = tool.execute("cancelled", args, cancelled, ToolUpdates::new()).await.unwrap_err();
    assert!(err.0.to_ascii_lowercase().contains("abort"), "{}", err.0);
}

/// ts: namespace output is bounded and oversized inventories degrade to a marked, capped search
#[test]
fn namespace_output_is_bounded_and_oversized_inventories_degrade_to_a_marked_capped_search() {
    let tools: Vec<Arc<dyn AgentTool>> = (0..150)
        .map(|i| SimpleTool::new(&format!("tool_{i}"), Some("mcp:one")).with_desc("x".repeat(1024)).arc())
        .collect();
    let discovery = create_pi_tool_discovery(Arc::new(DynamicHost::new(tools)));
    let result = discovery.describe_namespace(&json!("mcp:one")).unwrap();
    assert_eq!(field(&result, "truncated"), &json!(true));
    assert!(to_string(&result).len() <= 32_768);

    let reported = Arc::new(Mutex::new(Vec::new()));
    let rep_clone = Arc::clone(&reported);
    let mut host = DynamicHost::new((0..600).map(|i| SimpleTool::new(&format!("tool_{i}"), None).arc()).collect());
    host.on_truncated = Some(Arc::new(move |n| rep_clone.lock().unwrap().push(n)));
    let excessive = create_pi_tool_discovery(Arc::new(host));
    let capped = excessive.search_tools(&json!("tool_5"), &json!({})).unwrap();
    assert!(capped.get("inventoryTruncated").is_none());
    assert_eq!(names(&capped)[0], "tool_5");
    assert_eq!(names(&excessive.search_tools(&json!("tool_599"), &json!({})).unwrap()), vec!["tool_599"]);
    assert_eq!(names(&excessive.search_tools(&json!("tool_511"), &json!({})).unwrap()), vec!["tool_511"]);
    assert!(reported.lock().unwrap().is_empty());

    let single = create_pi_tool_discovery(Arc::new(DynamicHost::new(vec![SimpleTool::new("one", None).arc()])));
    assert!(single.search_tools(&json!(""), &json!({})).unwrap().get("inventoryTruncated").is_none());
}

/// ts: the inventory limit counts callable tools while excluded wrappers stay undiscoverable
#[test]
fn the_inventory_limit_counts_callable_tools_while_excluded_wrappers_stay_undiscoverable() {
    let mut admitted: Vec<Arc<dyn AgentTool>> =
        (0..512).map(|i| SimpleTool::new(&format!("tool_{i}"), Some("mcp:one")).arc()).collect();
    admitted.push(SimpleTool::new("codemode", None).arc());
    admitted.push(SimpleTool::new("excluded", Some("mcp:private")).arc());
    admitted.push(SimpleTool::new("tool_search", None).arc());
    let tools_slot = Arc::new(Mutex::new(admitted));
    let host = Arc::new(DynamicHost {
        tools: Arc::clone(&tools_slot),
        is_callable: Arc::new(|t| t.name() != "codemode" && t.name() != "excluded"),
        settled: None,
        on_truncated: Some(Arc::new(|_| {})),
        panic_on_tools: false,
    });
    let discovery = create_pi_tool_discovery(host);
    let r = discovery.search_tools(&json!("tool_511"), &json!({})).unwrap();
    assert_eq!(names(&r), vec!["tool_511"]);
    assert!(r.get("inventoryTruncated").is_none());
    assert!(names(&discovery.search_tools(&json!("codemode"), &json!({})).unwrap()).is_empty());
    assert!(names(&discovery.search_tools(&json!("tool_search"), &json!({})).unwrap()).is_empty());
    assert!(discovery.describe_namespace(&json!("mcp:private")).unwrap_err().contains("Unknown or unavailable"));

    tools_slot.lock().unwrap().push(SimpleTool::new("overflow", Some("mcp:one")).arc());
    let overflowing = discovery.search_tools(&json!("tool_511"), &json!({})).unwrap();
    assert!(overflowing.get("inventoryTruncated").is_none());
    assert_eq!(names(&overflowing), vec!["tool_511"]);
    assert_eq!(names(&discovery.search_tools(&json!("overflow"), &json!({})).unwrap()), vec!["overflow"]);

    tools_slot.lock().unwrap().retain(|t| t.name() != "overflow" && t.name() != "tool_511");
    assert!(names(&discovery.search_tools(&json!("tool_511"), &json!({})).unwrap()).is_empty());
    assert_eq!(names(&discovery.search_tools(&json!("tool_510"), &json!({})).unwrap()), vec!["tool_510"]);
}

/// ts: server descriptions make otherwise generic tools discoverable without exposing excluded servers
#[test]
fn server_descriptions_make_otherwise_generic_tools_discoverable_without_exposing_excluded_servers() {
    let mut generic = SimpleTool::new("query", Some("mcp:warehouse"));
    generic.discovery.as_mut().unwrap().description = Some("Inventory and shipment tracking".to_owned());
    let specific = SimpleTool::new("shipment_status", Some("mcp:shipping"));
    let mut excluded = SimpleTool::new("secret", Some("mcp:private"));
    excluded.discovery.as_mut().unwrap().description = Some("Private shipment records".to_owned());

    let tools_slot = Arc::new(Mutex::new(vec![generic.arc(), specific.clone().arc(), excluded.clone().arc()]));
    let host = Arc::new(DynamicHost {
        tools: Arc::clone(&tools_slot),
        is_callable: Arc::new(|t| t.name() != "secret"),
        settled: None,
        on_truncated: None,
        panic_on_tools: false,
    });
    let discovery = create_pi_tool_discovery(host);
    assert_eq!(
        names(&discovery.search_tools(&json!("shipment"), &json!({})).unwrap()),
        vec!["shipment_status", "query"]
    );
    assert_eq!(names(&discovery.search_tools(&json!("inventory"), &json!({})).unwrap()), vec!["query"]);
    assert!(
        names(&discovery.search_tools(&json!("inventory"), &json!({ "namespace": "mcp:shipping" })).unwrap())
            .is_empty()
    );
    *tools_slot.lock().unwrap() = vec![specific.arc(), excluded.arc()];
    assert!(names(&discovery.search_tools(&json!("inventory"), &json!({})).unwrap()).is_empty());
}

/// ts: saved multibyte descriptions remain discoverable alongside independent tools
#[tokio::test]
async fn saved_multibyte_descriptions_remain_discoverable_alongside_independent_tools() {
    let description = "雪".repeat(1024);
    let mut localized = SimpleTool::new("localized", Some("mcp:localized"));
    localized.discovery.as_mut().unwrap().description = Some(description.clone());
    let tools_slot = Arc::new(Mutex::new(vec![localized.clone().arc(), SimpleTool::new("independent", None).arc()]));
    let host = Arc::new(DynamicHost {
        tools: Arc::clone(&tools_slot),
        is_callable: Arc::new(|_| true),
        settled: None,
        on_truncated: None,
        panic_on_tools: false,
    });
    let discovery = create_pi_tool_discovery(host);
    assert_eq!(names(&discovery.search_tools(&json!("雪"), &json!({})).unwrap()), vec!["localized"]);
    assert_eq!(names(&discovery.search_tools(&json!("independent"), &json!({})).unwrap()), vec!["independent"]);
    let ns = discovery.describe_namespace(&json!("mcp:localized")).unwrap();
    assert_eq!(field(&ns, "description"), &json!(description));
    assert!(to_string(&ns).len() <= 32_768);

    let mut args = Object::new();
    args.insert("query", json!(""));
    let res = discovery.tool_search().execute("search", args, CancelSignal::new(), ToolUpdates::new()).await.unwrap();
    assert_eq!(names(res.structured_content.as_ref().unwrap()), vec!["independent", "localized"]);

    localized.discovery.as_mut().unwrap().description = Some(format!("{description}雪"));
    *tools_slot.lock().unwrap() = vec![localized.arc()];
    let err = discovery.search_tools(&json!(""), &json!({})).unwrap_err();
    assert!(err.contains("1,024 characters"), "{err}");
}

/// ts: tool_search waits for servers still discovering and stops waiting when cancelled
#[tokio::test]
async fn tool_search_waits_for_servers_still_discovering_and_stops_waiting_when_cancelled() {
    let tools_slot = Arc::new(Mutex::new(vec![SimpleTool::new("read_file", None).arc()]));
    let notify = Arc::new(tokio::sync::Notify::new());
    let arrived = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let notify_ref = Arc::clone(&notify);
    let arrived_ref = Arc::clone(&arrived);
    let host = Arc::new(DynamicHost {
        tools: Arc::clone(&tools_slot),
        is_callable: Arc::new(|_| true),
        settled: Some(Arc::new(move |signal| {
            let n = Arc::clone(&notify_ref);
            let a = Arc::clone(&arrived_ref);
            Some(Box::pin(async move {
                if a.load(std::sync::atomic::Ordering::SeqCst) {
                    return Ok(());
                }
                tokio::select! {
                    biased;
                    () = signal.cancelled() => Err("turn stopped".to_owned()),
                    () = n.notified() => Ok(()),
                }
            }))
        })),
        on_truncated: None,
        panic_on_tools: false,
    });
    let discovery = create_pi_tool_discovery(host);
    let tool = discovery.tool_search();

    let cancelled = CancelSignal::new();
    let mut args = Object::new();
    args.insert("query", json!("docs"));
    let sig = cancelled.clone();
    let abandoned = tokio::spawn({
        let tool = Arc::clone(&tool);
        let args = args.clone();
        async move { tool.execute("first", args, sig, ToolUpdates::new()).await }
    });
    tokio::task::yield_now().await;
    cancelled.cancel();
    let err = abandoned.await.unwrap().unwrap_err();
    assert!(err.0.contains("turn stopped") || err.0.to_ascii_lowercase().contains("abort"), "{}", err.0);

    let searching = tokio::spawn({
        let tool = Arc::clone(&tool);
        async move { tool.execute("second", args, CancelSignal::new(), ToolUpdates::new()).await }
    });
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    tools_slot.lock().unwrap().push(SimpleTool::new("docs_search", Some("mcp:docs")).arc());
    arrived.store(true, std::sync::atomic::Ordering::SeqCst);
    notify.notify_waiters();
    let result = searching.await.unwrap().unwrap();
    assert_eq!(names(result.structured_content.as_ref().unwrap()), vec!["docs_search"]);
}

/// ts: natural-language queries rank by any matching word instead of requiring all of them
#[test]
fn natural_language_queries_rank_by_any_matching_word_instead_of_requiring_all_of_them() {
    let linear = linear_server();
    let github = github_server();
    let inventory = vec![
        mcp_tool("linear__create_issue", "Create an issue in a Linear team", &linear),
        mcp_tool("linear__list_projects", "List projects", &linear),
        mcp_tool("github_work__createPullRequest", "Open a pull request", &github),
        mcp_tool("github_work__create_issue", "Create a GitHub issue", &github),
        SimpleTool::new("read_file", None).arc(),
    ];
    let discovery = create_pi_tool_discovery(Arc::new(DynamicHost::new(inventory.clone())));
    let ranked = names(&discovery.search_tools(&json!("create a new issue in linear"), &json!({})).unwrap());
    assert_eq!(ranked[0], "linear__create_issue");
    assert!(ranked.contains(&"github_work__create_issue".to_owned()));
    assert!(!ranked.contains(&"read_file".to_owned()));

    assert_eq!(
        names(&discovery.search_tools(&json!("pull requests"), &json!({})).unwrap())[0],
        "github_work__createPullRequest"
    );
    let mut top2: Vec<String> =
        names(&discovery.search_tools(&json!("creating issues"), &json!({})).unwrap()).into_iter().take(2).collect();
    top2.sort();
    assert_eq!(top2, vec!["github_work__create_issue", "linear__create_issue"]);
    assert_eq!(
        names(&discovery.search_tools(&json!("projects"), &json!({})).unwrap()),
        vec!["linear__list_projects", "read_file"]
    );
    assert_eq!(names(&discovery.search_tools(&json!("the"), &json!({ "limit": 20 })).unwrap()).len(), inventory.len());
    assert!(names(&discovery.search_tools(&json!("zebra"), &json!({})).unwrap()).is_empty());
}

/// ts: namespaces accept the service name and tool-name prefix as case- and separator-insensitive aliases
#[test]
fn namespaces_accept_the_service_name_and_tool_name_prefix_as_case_and_separator_insensitive_aliases() {
    let linear = linear_server();
    let github = github_server();
    let inventory = vec![
        mcp_tool("linear__create_issue", "Create an issue", &linear),
        mcp_tool("github_work__create_issue", "Create an issue", &github),
    ];
    let discovery = create_pi_tool_discovery(Arc::new(DynamicHost::new(inventory.clone())));
    for alias in ["github_work", "GitHub Work", "github-work", "GITHUB_WORK", &github.namespace] {
        assert_eq!(
            names(&discovery.search_tools(&json!("issue"), &json!({ "namespace": alias })).unwrap()),
            vec!["github_work__create_issue"],
            "{alias}"
        );
        assert_eq!(
            field(&discovery.describe_namespace(&json!(alias)).unwrap(), "namespace"),
            &json!(github.namespace),
            "{alias}"
        );
    }
    assert_eq!(field(&discovery.describe_namespace(&json!("linear")).unwrap(), "alias"), &json!("linear"));
    assert!(names(&discovery.search_tools(&json!("issue"), &json!({ "namespace": "gitlab" })).unwrap()).is_empty());
    assert!(discovery.describe_namespace(&json!("gitlab")).unwrap_err().contains("Unknown or unavailable"));

    let mut twin_meta = github.clone();
    twin_meta.namespace = "mcp:cccccccccccccccccccccccc".to_owned();
    twin_meta.alias = Some("github_work_2".to_owned());
    let mut with_twin = inventory;
    with_twin.push(mcp_tool("github_work_2__x", "x", &twin_meta));
    let ambiguous = create_pi_tool_discovery(Arc::new(DynamicHost::new(with_twin)));
    assert!(ambiguous.describe_namespace(&json!("GitHub Work")).unwrap_err().contains("matches several services"));
    assert_eq!(
        field(&ambiguous.describe_namespace(&json!("github_work_2")).unwrap(), "namespace"),
        &json!("mcp:cccccccccccccccccccccccc")
    );
}

/// ts: large admitted inventories support late namespace search and deterministic paging
#[test]
fn large_admitted_inventories_support_late_namespace_search_and_deterministic_paging() {
    for count in [64usize, 512, 1536] {
        let tools: Vec<Arc<dyn AgentTool>> = (0..count)
            .map(|i| {
                let ns = if i < count - 1 { "mcp:early" } else { "mcp:late" };
                SimpleTool::new(&format!("item_{i:04}"), Some(ns)).arc()
            })
            .collect();
        let last_name = format!("item_{:04}", count - 1);
        let discovery = create_pi_tool_discovery(Arc::new(DynamicHost::new(tools)));
        assert_eq!(
            names(&discovery.search_tools(&json!(last_name), &json!({ "limit": 1 })).unwrap()),
            vec![last_name.clone()]
        );
        assert_eq!(names(&discovery.describe_namespace(&json!("mcp:late")).unwrap()), vec![last_name]);
        let first = discovery.search_tools(&json!(""), &json!({ "namespace": "mcp:early", "limit": 2 })).unwrap();
        let second = discovery
            .search_tools(
                &json!(""),
                &json!({ "namespace": "mcp:early", "limit": 2, "offset": field(&first, "nextOffset").clone() }),
            )
            .unwrap();
        assert_eq!(names(&first), vec!["item_0000", "item_0001"]);
        assert_eq!(names(&second), vec!["item_0002", "item_0003"]);
    }
}

/// ts: schema byte paging never consumes a valid record from the next page
#[test]
fn schema_byte_paging_never_consumes_a_valid_record_from_the_next_page() {
    let tools: Vec<Arc<dyn AgentTool>> = ["a", "b", "c"]
        .into_iter()
        .map(|name| {
            SimpleTool::new(name, None)
                .with_params(json!({
                    "type": "object",
                    "properties": { "value": { "type": "string", "description": "x".repeat(12_000) } },
                }))
                .arc()
        })
        .collect();
    let discovery = create_pi_tool_discovery(Arc::new(DynamicHost::new(tools)));
    let first = discovery.search_tools(&json!(""), &json!({ "limit": 20 })).unwrap();
    assert_eq!(names(&first), vec!["a", "b"]);
    let second = discovery
        .search_tools(&json!(""), &json!({ "limit": 20, "offset": field(&first, "nextOffset").clone() }))
        .unwrap();
    assert_eq!(names(&second), vec!["c"]);
}

/// ts: truncated global search exposes a namespace directory and bounded late lookup
#[test]
fn truncated_global_search_exposes_a_namespace_directory_and_bounded_late_lookup() {
    let mut tools: Vec<Arc<dyn AgentTool>> =
        (0..4096).map(|i| SimpleTool::new(&format!("early_{i}"), Some("mcp:early")).arc()).collect();
    tools.push(SimpleTool::new("late_unique", Some("mcp:late")).arc());
    let discovery = create_pi_tool_discovery(Arc::new(DynamicHost::new(tools)));
    assert_eq!(
        field(&discovery.search_tools(&json!("late_unique"), &json!({})).unwrap(), "inventoryTruncated"),
        &json!(true)
    );
    let dir = discovery.search_tools(&json!(""), &json!({ "listNamespaces": true, "limit": 1 })).unwrap();
    assert_eq!(field(&dir, "namespaces"), &json!([{ "namespace": "mcp:early", "label": "Server mcp:early" }]));
    let next = discovery
        .search_tools(
            &json!(""),
            &json!({ "listNamespaces": true, "limit": 1, "offset": field(&dir, "nextOffset").clone() }),
        )
        .unwrap();
    assert_eq!(field(&next, "namespaces"), &json!([{ "namespace": "mcp:late", "label": "Server mcp:late" }]));
    assert_eq!(
        names(&discovery.search_tools(&json!("late_unique"), &json!({ "namespace": "mcp:late" })).unwrap()),
        vec!["late_unique"]
    );
}

/// ts: tool_search lists the namespace directory from a call that omits query
#[tokio::test]
async fn tool_search_lists_the_namespace_directory_from_a_call_that_omits_query() {
    let discovery = create_pi_tool_discovery(Arc::new(DynamicHost::new(vec![
        SimpleTool::new("read_docs", Some("mcp:docs")).arc(),
    ])));
    let tool = discovery.tool_search();
    let mut raw_args = Object::new();
    raw_args.insert("listNamespaces", Value::Bool(true));
    let validated = validate_tool_arguments(tool.name(), tool.parameters(), &raw_args, None).unwrap();
    let result = tool.execute("directory", validated, CancelSignal::new(), ToolUpdates::new()).await.unwrap();
    assert_eq!(
        field(result.structured_content.as_ref().unwrap(), "namespaces"),
        &json!([{ "namespace": "mcp:docs", "label": "Server mcp:docs" }])
    );
    let err = tool.execute("search", Object::new(), CancelSignal::new(), ToolUpdates::new()).await.unwrap_err();
    assert!(err.0.contains("search query"), "{}", err.0);
}

/// ts: namespace directory cursors can traverse beyond the ranked search cap
#[test]
fn namespace_directory_cursors_can_traverse_beyond_the_ranked_search_cap() {
    let tools: Vec<Arc<dyn AgentTool>> =
        (0..4102).map(|i| SimpleTool::new(&format!("t{i}"), Some(&format!("mcp:n{i:05}"))).arc()).collect();
    let discovery = create_pi_tool_discovery(Arc::new(DynamicHost::new(tools)));
    let page =
        discovery.search_tools(&json!(""), &json!({ "listNamespaces": true, "offset": 4080, "limit": 20 })).unwrap();
    let next = discovery
        .search_tools(&json!(""), &json!({ "listNamespaces": true, "offset": field(&page, "nextOffset").clone() }))
        .unwrap();
    assert_eq!(field(&next, "namespaces").as_array().unwrap().len(), 2);
}

/// ts: truncated search reserves envelope bytes for navigation and cursor
#[test]
fn truncated_search_reserves_envelope_bytes_for_navigation_and_cursor() {
    let tools: Vec<Arc<dyn AgentTool>> = (0..4097)
        .map(|i| {
            let params =
                if i < 2 { json!({ "type": "object", "description": "x".repeat(16_240) }) } else { Value::Null };
            SimpleTool::new(&format!("t{i}"), None).with_params(params).arc()
        })
        .collect();
    let discovery = create_pi_tool_discovery(Arc::new(DynamicHost::new(tools)));
    let result = discovery.search_tools(&json!(""), &json!({ "limit": 20 })).unwrap();
    assert!(to_string(&result).len() <= 32_768);
    assert_eq!(field(&result, "inventoryTruncated"), &json!(true));
}
