//! port-of: main/services/prompt-prefix-stability.test.ts

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use aiden_agent_core::{
    AgentContext, AgentError, AgentHooks, AgentMessage, AgentTool, AgentToolResult, AssistantEventStream, CancelSignal,
    CompletedTurn, StreamFn, StreamRequest, ToolExecution, ToolFailure, ToolUpdates, TurnUpdate, tool_declaration,
};
use aiden_agent_runtime::{
    AppendMessages, CompactionPort, Durability, HarnessExtras, HarnessOptions, NoCallbacks, OutcomeKind, RunInput,
    RunOptions, RuntimeHarness, SessionPort,
};
use aiden_agent_testkit::{FauxModel, FauxStep, clock, ids, memory_session, text_reply, tool_reply};
use aiden_approvals::approval_mode::{ApprovalMode, MacGrantClass};
use aiden_approvals::gate::{GateAccess, GateAction, GateContext, GateDecision, GateSurface, decide};
use aiden_chat_orchestration::prompt::{
    AdmittedTool, AgentsInstructionRefresher, ChatMcpServersSection, ChatPromptAssembly, ChatPromptAssemblyInput,
    ChatSystemPromptPermission, ChatTurnState, DiscoverableTool, McpServersSectionOptions, McpServersSectionRefresher,
    PROMPT_SECTION_KEY_FILE, PromptExtension, WithoutForgottenFactsSession, WorkspaceChatBasePromptInput,
    agents_instruction_nonce, assemble_chat_prompt, build_workspace_chat_base_prompt, chat_head_journaling,
    chat_prompt_secret, chat_state_request_messages, create_memory_extension_with, extension_chat_state,
    forget_prompt_section_device_keys, journaled_chat_state, journaled_mcp_servers_section, plan_chat_turn_state,
    prompt_section_device_key, render_mcp_servers_section, with_approved_memory_facts, with_head_chat_state,
};
use aiden_compaction::{Coordinator, CoordinatorOptions, DEFAULT_COMPACTION_SETTINGS, ProviderRetry};
use aiden_core::Clock;
use aiden_fs::sha256::sha256;
use aiden_generation_core::contracts::{MemoryFact, MemoryFactsPort, MemoryScope, PortError};
use aiden_generation_core::prompt_cache::{
    MAX_ANTHROPIC_CACHE_BREAKPOINTS, StableHeadRegistry, anthropic_cache_breakpoints, with_stable_head_breakpoint,
};
use aiden_json::{JsString, Object, Value, json};
use aiden_pi_ai::api::{anthropic_messages, google_generative_ai, openai_responses};
use aiden_pi_ai::{
    API_ANTHROPIC_MESSAGES, API_GOOGLE_GENERATIVE_AI, API_OPENAI_RESPONSES, CacheRetention, Context, Message,
    MessageContent, Model, SimpleStreamOptions, SystemMessage,
};
use async_trait::async_trait;

/// A message pass shared between the harness and its hooks.
type SharedMessageStep = Arc<Mutex<Box<dyn FnMut(Vec<AgentMessage>) -> Vec<AgentMessage> + Send>>>;

fn jget<'a>(mut val: &'a Value, path: &[&str]) -> &'a Value {
    for &key in path {
        val = val.get(key).unwrap_or_else(|| panic!("missing JSON key {key:?}"));
    }
    val
}

fn ts_fixture() -> Value {
    let raw = include_str!("../../../../parity/fixtures/agent/orchestration/prefix-stability.json");
    aiden_json::parse(raw).unwrap()
}

struct TestTool {
    name: String,
    description: String,
    output: String,
    parameters: Value,
}

impl TestTool {
    fn admitted(name: &str, description: &str, output: &str) -> AdmittedTool {
        let tool = Arc::new(Self {
            name: name.to_owned(),
            description: description.to_owned(),
            output: output.to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" }
                }
            }),
        });
        AdmittedTool::new(tool)
    }
}

#[async_trait]
impl AgentTool for TestTool {
    fn name(&self) -> &str {
        &self.name
    }
    fn label(&self) -> &str {
        &self.name
    }
    fn description(&self) -> &str {
        &self.description
    }
    fn parameters(&self) -> &Value {
        &self.parameters
    }
    async fn execute(
        &self,
        _tool_call_id: &str,
        _arguments: Object,
        _signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        Ok(AgentToolResult::text(&self.output))
    }
}

fn read_file_tool() -> AdmittedTool {
    TestTool::admitted("read_file", "Read a workspace file.", "file contents")
}

fn list_files_tool() -> AdmittedTool {
    TestTool::admitted("list_files", "List workspace files.", "a.ts\nb.ts")
}

fn workspace_tools() -> Vec<AdmittedTool> {
    vec![read_file_tool(), list_files_tool()]
}

fn codemode_tool() -> AdmittedTool {
    TestTool::admitted("codemode", "Run a short script over the available tools.", "ok")
}

/// An on-demand tool: declared only once the model loads it. Only the full declaration carries
/// the second sentence; the loader's catalog line stops at the first.
fn classify_tool() -> AdmittedTool {
    TestTool::admitted("classify", "Classify a document. Returns one label from the configured set.", "label: invoice")
}

fn on_demand_workspace_tools() -> Vec<AdmittedTool> {
    vec![read_file_tool(), list_files_tool(), codemode_tool(), classify_tool()]
}

fn workspace_chat(
    branch: Option<&str>,
    permission: ChatSystemPromptPermission,
    tools: Vec<AdmittedTool>,
    extensions: Vec<PromptExtension>,
) -> ChatPromptAssembly {
    let mut tool_names: Vec<String> = tools.iter().map(|t| t.name().to_owned()).collect();
    for ext in &extensions {
        for t in &ext.tools {
            tool_names.push(t.name().to_owned());
        }
    }
    let base = build_workspace_chat_base_prompt(&WorkspaceChatBasePromptInput {
        folder_path: Some("/workspace/project".to_owned()),
        branch: branch.map(str::to_owned),
        permission: Some(permission),
        skill_snapshot: None,
        tool_names,
        no_workspace: false,
    });
    assemble_chat_prompt(&ChatPromptAssemblyInput {
        base_prompt: base.system_prompt,
        base_skills: base.skills,
        bot: None,
        tools,
        base_skill_resources: Vec::new(),
        extensions,
        extension_revision: 0,
        model_options: None,
        allow_on_demand_tools: true,
    })
    .unwrap()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct WireSegment {
    pub(super) kind: &'static str,
    hash: String,
}

#[derive(Debug, Clone)]
pub(super) struct RecordedRequest {
    payload_json: String,
    pub(super) wire: Vec<WireSegment>,
    messages: Vec<Message>,
}

impl RecordedRequest {
    pub(super) fn carries(&self, needle: &str) -> bool {
        let escaped = aiden_json::to_string(&Value::from(needle));
        let inner = &escaped[1..escaped.len() - 1];
        self.payload_json.contains(inner)
    }

    fn user_texts(&self) -> Vec<String> {
        self.messages
            .iter()
            .filter_map(|m| match m {
                Message::User(u) => Some(u.content.text("")),
                _ => None,
            })
            .collect()
    }
}

fn short_hash(value: &Value) -> String {
    let serialized = aiden_json::to_string(value);
    let digest = sha256(serialized.as_bytes());
    let mut hex = String::with_capacity(16);
    for b in &digest[..8] {
        hex.push_str(&format!("{b:02x}"));
    }
    hex
}

fn without_cache_markers(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(without_cache_markers).collect()),
        Value::Object(obj) => {
            let mut out = Object::new();
            for (k, v) in obj.iter() {
                if k.as_str() != "cache_control" {
                    out.insert(k.as_str(), without_cache_markers(v));
                }
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

fn with_text_block_content(value: &Value) -> Value {
    let Some(obj) = value.as_object() else {
        return value.clone();
    };
    let role = obj.get("role").and_then(Value::as_str);
    if matches!(role, Some("user" | "assistant"))
        && let Some(content) = obj.get("content").and_then(Value::as_str)
    {
        let mut out = obj.clone();
        out.insert("content", json!([{ "type": "text", "text": content }]));
        return Value::Object(out);
    }
    value.clone()
}

fn wire_segment(kind: &'static str, value: &Value) -> WireSegment {
    let cleaned = without_cache_markers(&with_text_block_content(value));
    WireSegment { kind, hash: short_hash(&cleaned) }
}

fn prompt_wire_segments(payload: &Value) -> Vec<WireSegment> {
    let mut segments = Vec::new();
    let Some(obj) = payload.as_object() else {
        return segments;
    };
    // A Google payload carries its tools, system instruction and messages under `config`/`contents`.
    let google = obj
        .get("config")
        .filter(|config| config.as_object().is_some())
        .filter(|_| obj.get("contents").and_then(Value::as_array).is_some());
    if let Some(tools) =
        google.and_then(|config| config.get("tools")).or_else(|| obj.get("tools")).and_then(Value::as_array)
        && !tools.is_empty()
    {
        segments.push(wire_segment("tools", &Value::Array(tools.clone())));
    }
    if let Some(instructions) = obj.get("instructions")
        && instructions.as_js_string().is_some()
    {
        segments.push(wire_segment("system", instructions));
    }
    if let Some(instruction) =
        google.and_then(|config| config.get("systemInstruction")).or_else(|| obj.get("systemInstruction"))
    {
        segments.push(wire_segment("system", instruction));
    }
    if let Some(system) = obj.get("system") {
        if let Some(arr) = system.as_array() {
            for block in arr {
                segments.push(wire_segment("system", block));
            }
        } else if system.as_js_string().is_some() {
            segments.push(wire_segment("system", system));
        }
    }
    let items = obj
        .get("messages")
        .and_then(Value::as_array)
        .or_else(|| obj.get("input").and_then(Value::as_array))
        .or_else(|| obj.get("contents").and_then(Value::as_array))
        .cloned()
        .unwrap_or_default();
    for item in &items {
        let item_obj = item.as_object();
        if item_obj.and_then(|o| o.get("type")).and_then(Value::as_str) == Some("additional_tools") {
            segments.push(wire_segment("tools", item));
        } else if matches!(item_obj.and_then(|o| o.get("role")).and_then(Value::as_str), Some("system" | "developer")) {
            segments.push(wire_segment("system", item));
        } else {
            segments.push(wire_segment("messages", item));
        }
    }
    segments
}

pub(super) fn first_wire_mismatch(
    previous: &RecordedRequest,
    current: &RecordedRequest,
) -> Option<(usize, &'static str)> {
    for (idx, prev_seg) in previous.wire.iter().enumerate() {
        let Some(curr_seg) = current.wire.get(idx) else {
            break;
        };
        if curr_seg.hash != prev_seg.hash || curr_seg.kind != prev_seg.kind {
            return Some((idx, curr_seg.kind));
        }
    }
    None
}

/// `record(context, at)`: a request as `wire_api` sends it.
fn render_request(
    wire_api: &str,
    mid_conversation_system: bool,
    stable_head: Option<&str>,
    model: &Model,
    messages: &[Message],
) -> RecordedRequest {
    let mut model = model.clone();
    model.api = wire_api.to_owned();
    model.reasoning = true;
    let mut compat = Object::new();
    compat.insert("supportsMidConvoSystemMessages", Value::Bool(mid_conversation_system));
    if wire_api == API_OPENAI_RESPONSES {
        compat.insert("supportsAdditionalTools", Value::Bool(mid_conversation_system));
    } else {
        compat.insert("supportsMidConvoToolChanges", Value::Bool(mid_conversation_system));
    }
    model.compat = Some(compat);

    let ctx = Context { system_prompt: None, messages: messages.to_vec(), tools: None };
    let opts = SimpleStreamOptions {
        api_key: Some("offline-noncredential".to_owned()),
        cache_retention: Some(CacheRetention::Short),
        ..SimpleStreamOptions::default()
    };
    let http = match wire_api {
        API_OPENAI_RESPONSES => openai_responses::build_request(&model, &ctx, &opts).unwrap(),
        API_GOOGLE_GENERATIVE_AI => google_generative_ai::build_request(&model, &ctx, &opts).unwrap(),
        _ => anthropic_messages::build_request(&model, &ctx, &opts).unwrap(),
    };
    let mut payload: Value = aiden_json::parse(&http.body).unwrap();
    if wire_api == API_ANTHROPIC_MESSAGES
        && let Some(rewritten) = with_stable_head_breakpoint(&payload, stable_head)
    {
        payload = rewritten;
    }
    let payload_json = aiden_json::to_string(&payload);
    let wire = prompt_wire_segments(&payload);
    RecordedRequest { payload_json, wire, messages: messages.to_vec() }
}

struct RecordingStream {
    wire_api: &'static str,
    mid_conversation_system: bool,
    stable_head: Option<String>,
    inner: Arc<FauxModel>,
    recorded: Arc<Mutex<Vec<RecordedRequest>>>,
}

#[async_trait]
impl StreamFn for RecordingStream {
    async fn stream(&self, request: StreamRequest) -> Result<AssistantEventStream, AgentError> {
        let recorded = render_request(
            self.wire_api,
            self.mid_conversation_system,
            self.stable_head.as_deref(),
            &request.model,
            &request.messages,
        );
        self.recorded.lock().unwrap().push(recorded);
        self.inner.stream(request).await
    }
}

struct HarnessHooks {
    prepare: SharedMessageStep,
    transform: SharedMessageStep,
    /// `prepareNextTurnWithContext`: on-demand tools a step loaded join the next step.
    next_turn: Option<SharedNextTurn>,
}

/// A between-steps context preparation shared by the run and its hooks.
type SharedNextTurn = Arc<Mutex<Box<dyn FnMut(&AgentContext) -> Option<AgentContext> + Send>>>;

#[async_trait]
impl AgentHooks for HarnessHooks {
    async fn transform_context(
        &self,
        messages: Vec<AgentMessage>,
        _signal: &CancelSignal,
    ) -> Result<Vec<AgentMessage>, AgentError> {
        let prepared = (self.prepare.lock().unwrap())(messages);
        Ok((self.transform.lock().unwrap())(prepared))
    }

    async fn prepare_next_turn(
        &self,
        turn: &CompletedTurn,
        _signal: &CancelSignal,
    ) -> Result<Option<TurnUpdate>, AgentError> {
        let Some(next_turn) = &self.next_turn else {
            return Ok(None);
        };
        let next = (next_turn.lock().unwrap())(&turn.context);
        Ok(next.map(|context| TurnUpdate { context: Some(context), ..TurnUpdate::default() }))
    }
}

struct SyncUserAndState {
    prompt_id: String,
    prompt_content: String,
    prompt_ts: f64,
    preceding_entries: Vec<(String, Value)>,
    following_messages: Vec<AgentMessage>,
}

#[async_trait]
impl AppendMessages for SyncUserAndState {
    async fn append(&self, session: &dyn SessionPort, messages: &[AgentMessage]) -> Result<(), AgentError> {
        let map_err = |e: aiden_agent_runtime::SessionError| AgentError::new(e.0);
        for msg in messages {
            session.append_message(msg).await.map_err(map_err)?;
        }
        Ok(())
    }

    async fn append_with_entries(
        &self,
        session: &dyn SessionPort,
        _preceding_entries: &[(String, Value)],
        messages: &[AgentMessage],
        _visible_chat_message_id: Option<&str>,
    ) -> Result<(), AgentError> {
        let map_err = |e: aiden_agent_runtime::SessionError| AgentError::new(e.0);
        // Mirror syncChatMessagesToPiSession: skip everything if marker already in branch (retry).
        let branch = session.branch().await.map_err(map_err)?;
        let already_held = branch.iter().any(|e| match &e.kind {
            aiden_agent_runtime::EntryKind::Custom { custom_type, data } => {
                custom_type == "aiden.chat-message-marker.v1"
                    && data.get("chatMessageId").and_then(Value::as_str) == Some(self.prompt_id.as_str())
            }
            _ => false,
        });
        if !already_held {
            for (custom_type, data) in &self.preceding_entries {
                session.append_custom_entry(custom_type, data.clone()).await.map_err(map_err)?;
            }
            session
                .append_custom_entry("aiden.chat-message-marker.v1", json!({ "chatMessageId": self.prompt_id }))
                .await
                .map_err(map_err)?;
            if messages.is_empty() {
                session
                    .append_message(&AgentMessage::user_text(&self.prompt_content, self.prompt_ts))
                    .await
                    .map_err(map_err)?;
                for f in &self.following_messages {
                    session.append_message(f).await.map_err(map_err)?;
                }
            } else {
                for msg in messages {
                    session.append_message(msg).await.map_err(map_err)?;
                }
            }
        }
        Ok(())
    }
}

pub(super) struct PromptPrefixHarness {
    wire_api: &'static str,
    mid_conversation_system: bool,
    pub(super) session: Arc<aiden_agent_runtime::MemorySession>,
    requests: Vec<RecordedRequest>,
    turn_number: usize,
    last_prompt: Option<(String, String, f64)>,
    agents_roots: Option<(PathBuf, PathBuf, PathBuf)>,
    mcp_section: Option<Box<dyn Fn() -> String + Send>>,
    heads: StableHeadRegistry,
    /// llm-client's late MCP discovery (`lateMcp`): tools admitted after the turn started, read on
    /// every inventory lookup, and how many servers are still connecting. When set, the
    /// `mcp_servers` section is built from the turn's tools and the runtime's callable inventory
    /// through `ChatMcpServersSection`, and codemode turns can call the late tools.
    late_mcp: Option<LateMcp>,
    /// The turn's runtime once it exists (`runtime`), for `callable_tools` / nested calls.
    runtime: Arc<Mutex<Option<RuntimeHarness>>>,
    /// `wrapStream`: what the chat's stream passes through before the model.
    pub(super) wrap_stream: Option<WrapStream>,
    /// `compaction()`: builds the turn's coordinator from the harness's own options.
    pub(super) compaction: Option<BuildCoordinator>,
    /// The clock every turn reads; a fresh fixed one per turn when unset.
    pub(super) clock: Option<Arc<dyn Clock>>,
}

/// `wrapStream(streamFn)`.
pub(super) type WrapStream = Arc<dyn Fn(Arc<dyn StreamFn>) -> Arc<dyn StreamFn> + Send + Sync>;
/// `compaction()`.
pub(super) type BuildCoordinator = Arc<dyn Fn(CoordinatorOptions) -> Coordinator + Send + Sync>;

/// `lateMcp: { tools(), pending() }`.
#[derive(Clone)]
struct LateMcp {
    tools: Arc<dyn Fn() -> Vec<Arc<dyn AgentTool>> + Send + Sync>,
    pending: Arc<dyn Fn() -> usize + Send + Sync>,
}

/// A tool as the `mcp_servers` section reads it (`PiDiscoverableTool`).
fn discoverable(tool: &dyn AgentTool) -> DiscoverableTool {
    DiscoverableTool {
        name: tool.name().to_owned(),
        discovery: tool.discovery().map(|discovery| aiden_chat_orchestration::prompt::ToolDiscoveryMetadata {
            namespace: discovery.namespace,
            label: discovery.label,
            alias: discovery.alias,
            description: discovery.description,
            instructions: discovery.instructions,
        }),
        is_mcp: tool.mcp_identity().is_some(),
    }
}

impl PromptPrefixHarness {
    pub(super) fn new(wire_api: &'static str, mid_conversation_system: bool) -> Self {
        Self {
            wire_api,
            mid_conversation_system,
            session: memory_session("prompt-prefix-harness"),
            requests: Vec::new(),
            turn_number: 0,
            last_prompt: None,
            agents_roots: None,
            mcp_section: None,
            heads: StableHeadRegistry::new(),
            late_mcp: None,
            runtime: Arc::new(Mutex::new(None)),
            wrap_stream: None,
            compaction: None,
            clock: None,
        }
    }

    async fn turn_with_assembly(
        &mut self,
        prompt: &str,
        assembly: &ChatPromptAssembly,
        responses: Vec<FauxStep>,
    ) -> Vec<RecordedRequest> {
        self.turn_inner(prompt, false, Some(assembly), None, None, None, responses).await
    }

    pub(super) async fn turn_with_system(
        &mut self,
        prompt: &str,
        system_prompt: &str,
        tools: Vec<AdmittedTool>,
        responses: Vec<FauxStep>,
    ) -> Vec<RecordedRequest> {
        self.turn_inner(prompt, false, None, Some((system_prompt.to_owned(), tools)), None, None, responses).await
    }

    pub(super) async fn turn_with_state(
        &mut self,
        prompt: &str,
        retry: bool,
        branch: Option<&str>,
        permission: ChatSystemPromptPermission,
        extensions: Vec<PromptExtension>,
        responses: Vec<FauxStep>,
    ) -> Vec<RecordedRequest> {
        self.turn_inner(
            prompt,
            retry,
            None,
            None,
            Some((branch.map(str::to_owned), permission, extensions)),
            None,
            responses,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn turn_inner(
        &mut self,
        prompt: &str,
        retry: bool,
        explicit_assembly: Option<&ChatPromptAssembly>,
        raw_head: Option<(String, Vec<AdmittedTool>)>,
        chat_state: Option<(Option<String>, ChatSystemPromptPermission, Vec<PromptExtension>)>,
        extra_following: Option<Vec<AgentMessage>>,
        responses: Vec<FauxStep>,
    ) -> Vec<RecordedRequest> {
        self.try_turn(prompt, retry, explicit_assembly, raw_head, chat_state, extra_following, responses)
            .await
            .unwrap_or_else(|failure| panic!("{failure}"))
    }

    /// One turn; `Err` says how it ended when it did not complete.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn try_turn(
        &mut self,
        prompt: &str,
        retry: bool,
        explicit_assembly: Option<&ChatPromptAssembly>,
        raw_head: Option<(String, Vec<AdmittedTool>)>,
        chat_state: Option<(Option<String>, ChatSystemPromptPermission, Vec<PromptExtension>)>,
        extra_following: Option<Vec<AgentMessage>>,
        responses: Vec<FauxStep>,
    ) -> Result<Vec<RecordedRequest>, String> {
        self.turn_number += 1;
        let ts_clock: Arc<dyn Clock> = self.clock.clone().unwrap_or_else(|| clock());
        let now = ts_clock.now_ms() as f64 + self.turn_number as f64 * 100.0;
        let (prompt_id, prompt_content, prompt_ts) = if retry {
            self.last_prompt.clone().expect("earlier prompt required for retry")
        } else {
            let p = (format!("prompt-{}", self.turn_number), prompt.to_owned(), now);
            self.last_prompt = Some(p.clone());
            p
        };
        if retry {
            let branch = self.session.branch().await.unwrap();
            let marker_idx = branch
                .iter()
                .position(|e| match &e.kind {
                    aiden_agent_runtime::EntryKind::Custom { custom_type, data } => {
                        custom_type == "aiden.chat-message-marker.v1"
                            && data.get("chatMessageId").and_then(Value::as_str) == Some(prompt_id.as_str())
                    }
                    _ => false,
                })
                .expect("prompt marker in branch");
            // On retry, the prompt itself is already held in the journal right after its marker.
            let target = branch.get(marker_idx + 1).unwrap_or(&branch[marker_idx]);
            self.session.move_to(Some(&target.id)).await.unwrap();
        }

        let mut preceding_entries = Vec::new();
        let mut following_messages = extra_following.unwrap_or_default();
        let mut session_port: Arc<dyn SessionPort> = self.session.clone();
        let mut transform_fn: Box<dyn FnMut(Vec<AgentMessage>) -> Vec<AgentMessage> + Send> =
            Box::new(|m| aiden_chat_orchestration::generation::trim_request_screenshots(&m));

        let computed_assembly: Option<ChatPromptAssembly>;
        // `assembly.deferredTools` and `assembly.contributions.tools` (the inventory the section
        // reads until the runtime exists).
        let mut deferred_tools: Vec<AdmittedTool> = Vec::new();
        let mut contribution_tools: Option<Vec<Arc<dyn AgentTool>>> = None;
        let (system_prompt, tools, head_tools, stable_head, on_demand) = if let Some((b, perm, exts)) = chat_state {
            let branch_entries = self.session.branch().await.unwrap();
            let (mem, canvas) = extension_chat_state(&exts);
            let current = with_approved_memory_facts(
                ChatTurnState { branch: b, permission: perm, memory: mem, approved: None, canvas },
                &branch_entries,
                &exts,
            );
            let journaled = journaled_chat_state(&branch_entries);
            let plan = plan_chat_turn_state(Some(&journaled), &current, true);
            let (with_prompt, _) = chat_head_journaling(&plan, true, true);
            preceding_entries = with_prompt;
            if let Some(update_msg) = plan.build_update(prompt_ts) {
                following_messages.push(update_msg);
            }
            session_port = Arc::new(WithoutForgottenFactsSession::new(self.session.clone(), current.clone()));
            let head_for_transform = plan.head.clone();
            let current_for_transform = current.clone();
            transform_fn = Box::new(move |msgs| {
                chat_state_request_messages(&head_for_transform, &current_for_transform, None, &msgs)
            });
            let head_exts = with_head_chat_state(&exts, &plan.head.memory, &plan.head.canvas);
            let asm = workspace_chat(plan.head.branch.as_deref(), plan.head.permission, workspace_tools(), head_exts);
            computed_assembly = Some(asm);
            let a = computed_assembly.as_ref().unwrap();
            let history = session_port.build_context().await.unwrap().messages;
            (
                a.system_prompt.clone(),
                a.tools_for(&history, &[], &[]),
                a.head_tools.clone(),
                a.stable_head.clone(),
                a.on_demand_tools.clone(),
            )
        } else if let Some(asm) = explicit_assembly {
            let history = session_port.build_context().await.unwrap().messages;
            deferred_tools = asm.deferred_tools.clone();
            contribution_tools = Some(asm.contributions.tools.iter().map(|tool| Arc::clone(&tool.tool)).collect());
            (
                asm.system_prompt.clone(),
                asm.tools_for(&history, &[], &[]),
                asm.head_tools.clone(),
                asm.stable_head.clone(),
                asm.on_demand_tools.clone(),
            )
        } else {
            let (sys, t) = raw_head.unwrap();
            (sys, t.clone(), t, None, None)
        };

        // llm-client's between-steps preparation: on-demand tools a step loaded join the next step.
        let next_turn: Option<SharedNextTurn> = on_demand.map(|on_demand| {
            let mut catalog: HashMap<String, AdmittedTool> = HashMap::new();
            for tool in &on_demand.head_tools {
                catalog.insert(tool.name().to_owned(), tool.clone());
            }
            for tool in &on_demand.on_demand {
                catalog.insert(tool.name().to_owned(), tool.clone());
            }
            Arc::new(Mutex::new(Box::new(move |context: &AgentContext| -> Option<AgentContext> {
                let current: Vec<AdmittedTool> =
                    context.tools.iter().filter_map(|tool| catalog.get(tool.name()).cloned()).collect();
                let next = on_demand.prepare(&context.messages, &current)?;
                // Keep the run's own tools (extensions in other tests) and append what the step loaded.
                let mut tools = context.tools.clone();
                for tool in next {
                    if !tools.iter().any(|present| present.name() == tool.name()) {
                        tools.push(tool.tool);
                    }
                }
                Some(AgentContext { messages: context.messages.clone(), tools })
            }) as Box<dyn FnMut(&AgentContext) -> Option<AgentContext> + Send>))
        });

        self.heads.remember("prompt-prefix-harness", stable_head.as_deref());

        let history = session_port.build_context().await.unwrap().messages;
        let head_sys = AgentMessage::System(SystemMessage {
            content: MessageContent::Text(system_prompt),
            sections: None,
            tools_added: (!head_tools.is_empty()).then(|| head_tools.iter().map(|t| tool_declaration(t)).collect()),
            tools_removed: None,
            timestamp: prompt_ts,
        });
        let mut initial_messages = vec![head_sys];
        let mut agents_refresher = self.agents_roots.as_ref().map(|(user_data, global_root, ws_root)| {
            let clk = ts_clock.clone();
            AgentsInstructionRefresher::new(
                user_data,
                "prompt-prefix-harness",
                global_root,
                Some(ws_root.as_path()),
                Arc::new(move || clk.now_ms() as f64),
            )
            .unwrap()
        });
        let mut mcp_refresher = self.mcp_section.as_ref().map(|render| {
            let text = render();
            McpServersSectionRefresher::new(Box::new(move || text.clone()), Box::new(|| 0.0))
        });
        // The turn's runtime does not exist yet (`runtime = undefined`).
        *self.runtime.lock().unwrap() = None;
        let journaled_section = match self.late_mcp {
            Some(_) => journaled_mcp_servers_section(&self.session.branch().await.unwrap()),
            None => None,
        };
        let codemode = tools.iter().any(|tool| tool.name() == "codemode");
        // llm-client: the turn's admitted tools until the runtime exists, then its callable inventory.
        let chat_mcp_section = self.late_mcp.as_ref().map(|late| {
            let runtime = Arc::clone(&self.runtime);
            let fallback: Vec<Arc<dyn AgentTool>> =
                contribution_tools.clone().unwrap_or_else(|| tools.iter().map(|tool| Arc::clone(&tool.tool)).collect());
            let pending = Arc::clone(&late.pending);
            Arc::new(tokio::sync::Mutex::new(ChatMcpServersSection::new(
                Box::new(move || {
                    let inventory = match runtime.lock().unwrap().as_ref() {
                        Some(runtime) => runtime.callable_tools(),
                        None => fallback.clone(),
                    };
                    inventory.iter().map(|tool| discoverable(tool.as_ref())).collect()
                }),
                tools.iter().map(|tool| tool.name().to_owned()).collect(),
                Some(Box::new(move || pending())),
                journaled_section.clone(),
                false,
                None,
            )))
        });
        let section_for_prepare = chat_mcp_section.clone();

        let apply_sections = move |mut msgs: Vec<AgentMessage>| -> Vec<AgentMessage> {
            if let Some(ref mut ar) = agents_refresher {
                msgs = ar.apply(msgs).unwrap();
            }
            if let Some(section) = &section_for_prepare {
                msgs = section.try_lock().expect("the section is never held across a step").apply(msgs);
            } else if let Some(ref mut mr) = mcp_refresher {
                msgs = mr.apply(msgs);
            }
            msgs
        };

        let prepare_box: SharedMessageStep = Arc::new(Mutex::new(Box::new(apply_sections)));
        // Section patches sit at the prompt head right after head_sys, before persisted turn history.
        initial_messages = (prepare_box.lock().unwrap())(initial_messages);
        initial_messages.extend(history);
        if let Some(section) = &chat_mcp_section {
            section.lock().await.record(self.session.as_ref()).await.unwrap();
        }

        let mut faux = FauxModel::new(responses);
        if let Some(clock) = &self.clock {
            // A scripted reply is dated when its turn's script is written, as in TS.
            faux = faux.with_clock(Arc::new(aiden_core::FakeClock::new(clock.now_ms())));
        }
        let faux = Arc::new(faux);
        let recorded_this_turn = Arc::new(Mutex::new(Vec::new()));
        let stream: Arc<dyn StreamFn> = Arc::new(RecordingStream {
            wire_api: self.wire_api,
            mid_conversation_system: self.mid_conversation_system,
            stable_head: self.heads.head_for(Some("prompt-prefix-harness")).map(str::to_owned),
            inner: faux.clone(),
            recorded: recorded_this_turn.clone(),
        });
        let stream = match &self.wrap_stream {
            Some(wrap) => wrap(stream),
            None => stream,
        };
        let model = Model { api: self.wire_api.to_owned(), ..faux.model() };
        let options = CoordinatorOptions {
            session: session_port.clone(),
            runtime: faux.clone(),
            model: model.clone(),
            thinking_level: Some("off".to_owned()),
            settings: DEFAULT_COMPACTION_SETTINGS,
            provider_retry: ProviderRetry::default(),
            clock: ts_clock.clone(),
            ids: ids(),
            on_event: None,
        };
        let coordinator = match &self.compaction {
            Some(build) => build(options),
            None => Coordinator::new(options).unwrap(),
        };
        let hooks =
            Arc::new(HarnessHooks { prepare: prepare_box, transform: Arc::new(Mutex::new(transform_fn)), next_turn });
        let tool_arcs: Vec<Arc<dyn AgentTool>> = tools.into_iter().map(|t| Arc::new(t) as Arc<dyn AgentTool>).collect();

        let faults: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let faults_sink = faults.clone();
        let late_extras = self.late_mcp.clone();
        let extras = HarnessExtras {
            deferred_tools: if late_extras.is_some() {
                deferred_tools.iter().map(|tool| Arc::clone(&tool.tool)).collect()
            } else {
                Vec::new()
            },
            late_deferred_tools: late_extras
                .filter(|_| codemode)
                .map(|late| Arc::new(move || (late.tools)()) as aiden_agent_runtime::harness::LateDeferredToolsFn),
            ..HarnessExtras::default()
        };
        let harness = RuntimeHarness::with_extras(
            HarnessOptions {
                model,
                thinking_level: "off".to_owned(),
                tools: tool_arcs,
                messages: initial_messages,
                stream,
                host: hooks,
                extensions: Vec::new(),
                spending_limit_reached: None,
                on_fault: Some(Arc::new(move |f| {
                    faults_sink.lock().unwrap().push(format!("{:?}: {}", f.source, f.message));
                })),
                durability: Some(Durability {
                    session: session_port,
                    compaction: Arc::new(coordinator) as Arc<dyn CompactionPort>,
                    append_messages: Arc::new(SyncUserAndState {
                        prompt_id,
                        prompt_content: prompt_content.clone(),
                        prompt_ts,
                        preceding_entries,
                        following_messages: following_messages.clone(),
                    }),
                    effects: None,
                }),
                accounting: None,
                tool_execution: ToolExecution::Sequential,
                clock: ts_clock,
                ids: ids(),
            },
            extras,
        );
        *self.runtime.lock().unwrap() = Some(harness.clone());
        let run_input = if retry {
            RunInput::ContinueDurableTail
        } else {
            RunInput::AppendAndRun {
                message: AgentMessage::user_text(&prompt_content, prompt_ts),
                following: following_messages,
            }
        };
        let outcome = harness
            .run_managed(
                run_input,
                RunOptions {
                    callbacks: Arc::new(NoCallbacks),
                    max_cut_off_continuations: 0,
                    max_stop_continuations: 0,
                },
            )
            .await;
        let recorded = recorded_this_turn.lock().unwrap().clone();
        if !outcome.as_ref().is_ok_and(|outcome| outcome.kind == OutcomeKind::Completed) {
            return Err(format!(
                "turn {} (retry={retry}) recorded={} outcome={outcome:?} faults={:?}",
                self.turn_number,
                recorded.len(),
                faults.lock().unwrap()
            ));
        }
        self.requests.extend(recorded.iter().cloned());
        Ok(recorded)
    }

    /// `record(context)`: a request the chat's own stream did not send, rendered on its wire.
    pub(super) fn record(&self, model: &Model, messages: &[Message]) -> RecordedRequest {
        let head = self.heads.head_for(Some("prompt-prefix-harness"));
        render_request(self.wire_api, self.mid_conversation_system, head, model, messages)
    }

    async fn journaled_state(&self) -> aiden_chat_orchestration::prompt::JournaledChatState {
        journaled_chat_state(&self.session.branch().await.unwrap())
    }
}

const WIRES: &[(&str, bool, &str)] = &[
    (API_ANTHROPIC_MESSAGES, false, "Anthropic Messages"),
    (API_ANTHROPIC_MESSAGES, true, "Anthropic Messages with in-place system messages"),
    (API_OPENAI_RESPONSES, true, "OpenAI Responses with in-place system messages"),
];

fn mcp_section() -> String {
    "<mcp_servers>\nlinear: issue tracker tools.\n</mcp_servers>".to_owned()
}

struct MemoryTestStore {
    always_on: Arc<Mutex<Vec<MemoryFact>>>,
    all_approved: Arc<Mutex<Result<Vec<MemoryFact>, String>>>,
}

struct AlwaysOnPort(Arc<Mutex<Vec<MemoryFact>>>);
impl MemoryFactsPort for AlwaysOnPort {
    fn facts(&self, _scope: &MemoryScope) -> Result<Vec<MemoryFact>, PortError> {
        Ok(self.0.lock().unwrap().clone())
    }
}

struct AllApprovedPort(Arc<Mutex<Result<Vec<MemoryFact>, String>>>);
impl MemoryFactsPort for AllApprovedPort {
    fn facts(&self, _scope: &MemoryScope) -> Result<Vec<MemoryFact>, PortError> {
        self.0.lock().unwrap().clone().map_err(PortError)
    }
}

pub(super) fn memory_extension_from(
    always_on: Vec<MemoryFact>,
    all_approved: Result<Vec<MemoryFact>, String>,
) -> PromptExtension {
    let scope = MemoryScope::Workspace("workspace-1".to_owned());
    let store = MemoryTestStore {
        always_on: Arc::new(Mutex::new(always_on)),
        all_approved: Arc::new(Mutex::new(all_approved)),
    };
    create_memory_extension_with(
        Arc::new(AlwaysOnPort(store.always_on)),
        Arc::new(AllApprovedPort(store.all_approved)),
        &scope,
        None,
        None,
    )
    .unwrap()
}

pub(super) fn mem_fact(id: &str, text: &str) -> MemoryFact {
    MemoryFact { id: id.to_owned(), text: JsString::from(text), updated_at: 1.0 }
}

fn temp_agents_roots(contents: &str) -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let global = dir.path().join("global");
    let workspace = dir.path().join("workspace");
    let user_data = dir.path().join("user-data");
    fs::create_dir_all(&global).unwrap();
    fs::create_dir_all(&workspace).unwrap();
    fs::create_dir_all(&user_data).unwrap();
    if !contents.is_empty() {
        fs::write(workspace.join("AGENTS.md"), contents).unwrap();
    }
    (dir, user_data, global, workspace)
}

fn tail_of(req: &RecordedRequest) -> String {
    req.user_texts().into_iter().last().unwrap_or_default()
}

/// One turn that loads `classify` through `load_tools` and stops.
async fn load_classify(h: &mut PromptPrefixHarness, assembly: &ChatPromptAssembly) -> Vec<RecordedRequest> {
    h.turn_with_assembly(
        "Classify the attachment.",
        assembly,
        vec![
            tool_reply(&[("c1", "load_tools", json!({ "names": ["classify"] }))]).into(),
            text_reply("Loaded.").into(),
        ],
    )
    .await
}

/// ts: a second turn extends the first turn's request (${label})
#[tokio::test]
async fn a_second_turn_extends_the_first_turns_request() {
    let fixture = ts_fixture();
    // Verify Rust's base prompt and wire serialization match the TS fixture byte for byte.
    let assembly = workspace_chat(Some("main"), ChatSystemPromptPermission::Ask, workspace_tools(), Vec::new());
    assert_eq!(assembly.system_prompt, jget(&fixture, &["workspaceBasePrompt", "askMain"]).as_str().unwrap());

    for &(wire, mid, _label) in WIRES {
        let mut h = PromptPrefixHarness::new(wire, mid);
        let one = h
            .turn_with_assembly("Summarize the project.", &assembly, vec![text_reply("It is a small project.").into()])
            .await;
        let two =
            h.turn_with_assembly("Now list the files.", &assembly, vec![text_reply("Here they are.").into()]).await;
        let prev = one.last().unwrap();
        let curr = &two[0];
        assert_eq!(first_wire_mismatch(prev, curr), None);
        assert!(curr.wire.len() > prev.wire.len(), "turn 2 appends to the prefix");
        if wire == API_ANTHROPIC_MESSAGES && !mid {
            let p1: Value = aiden_json::parse(&prev.payload_json).unwrap();
            let p2: Value = aiden_json::parse(&curr.payload_json).unwrap();
            assert_eq!(jget(&p1, &["system"]), jget(&fixture, &["wirePrefixes", "anthropicTurn1", "system"]));
            assert_eq!(jget(&p2, &["system"]), jget(&fixture, &["wirePrefixes", "anthropicTurn2", "system"]));
            assert_eq!(jget(&p1, &["tools"]), jget(&fixture, &["wirePrefixes", "anthropicTurn1", "tools"]));
            assert_eq!(jget(&p2, &["tools"]), jget(&fixture, &["wirePrefixes", "anthropicTurn2", "tools"]));
        } else if wire == API_OPENAI_RESPONSES {
            let p1: Value = aiden_json::parse(&prev.payload_json).unwrap();
            let p2: Value = aiden_json::parse(&curr.payload_json).unwrap();
            assert_eq!(jget(&p1, &["input"]), jget(&fixture, &["wirePrefixes", "responsesTurn1", "input"]));
            assert_eq!(jget(&p2, &["input"]), jget(&fixture, &["wirePrefixes", "responsesTurn2", "input"]));
        }
    }
}

/// ts: the Google wire renders a chat's system instruction and tools inline, and every request extends the one before it
#[tokio::test]
async fn the_google_wire_renders_a_chats_system_instruction_and_tools_inline_and_every_request_extends_the_one_before_it()
 {
    let assembly = workspace_chat(Some("main"), ChatSystemPromptPermission::Ask, workspace_tools(), Vec::new());
    let mut h = PromptPrefixHarness::new(API_GOOGLE_GENERATIVE_AI, false);
    let one = h
        .turn_with_assembly(
            "Read both files.",
            &assembly,
            vec![
                tool_reply(&[("c1", "list_files", json!({}))]).into(),
                tool_reply(&[("c2", "read_file", json!({ "path": "a.ts" }))]).into(),
                text_reply("Done.").into(),
            ],
        )
        .await;
    let two = h.turn_with_assembly("Now summarize them.", &assembly, vec![text_reply("Two small files.").into()]).await;
    let requests: Vec<&RecordedRequest> = one.iter().chain(two.iter()).collect();
    assert_eq!(requests.len(), 4);
    for index in 1..requests.len() {
        assert_eq!(first_wire_mismatch(requests[index - 1], requests[index]), None, "request {}", index + 1);
    }
    for request in &requests {
        assert!(!request.payload_json.contains("cachedContent"), "the adapter names no cached content");
        assert_eq!(
            request.wire.iter().take(2).map(|segment| segment.kind).collect::<Vec<_>>(),
            vec!["tools", "system"],
            "the prefix is sent inline"
        );
        assert!(request.carries("list_files"), "the tool declarations reach the request");
    }
}

/// ts: an unchanged MCP section keeps the prefix (${label})
#[tokio::test]
async fn an_unchanged_mcp_section_keeps_the_prefix() {
    let fixture = ts_fixture();
    let linear_tool = DiscoverableTool::mcp(
        "linear_search",
        "mcp:linear000000000000000000",
        "Linear",
        Some("linear".to_owned()),
        Some("Issue tracker tools.".to_owned()),
    );
    let rendered = render_mcp_servers_section(
        &[linear_tool],
        &McpServersSectionOptions {
            declared: HashSet::from(["read_file".into(), "list_files".into(), "codemode".into()]),
            connecting: false,
        },
    );
    assert_eq!(rendered, jget(&fixture, &["mcpSectionText"]).as_str().unwrap());

    let assembly = workspace_chat(Some("main"), ChatSystemPromptPermission::Ask, workspace_tools(), Vec::new());
    for &(wire, mid, _label) in WIRES {
        let mut h = PromptPrefixHarness::new(wire, mid);
        h.mcp_section = Some(Box::new(mcp_section));
        let one = h
            .turn_with_assembly("Summarize the project.", &assembly, vec![text_reply("It is a small project.").into()])
            .await;
        let two =
            h.turn_with_assembly("Now list the files.", &assembly, vec![text_reply("Here they are.").into()]).await;
        assert_eq!(first_wire_mismatch(one.last().unwrap(), &two[0]), None);
        assert!(two[0].carries("linear: issue tracker tools."), "the section still reaches turn 2");
    }
}

/// ts: an MCP server removed mid-chat leaves the section at the next turn (${label})
#[tokio::test]
async fn an_mcp_server_removed_mid_chat_leaves_the_section_at_the_next_turn() {
    let linear = DiscoverableTool::mcp(
        "linear_search",
        "mcp:linear000000000000000000",
        "Linear",
        Some("linear".to_owned()),
        Some("Issue tracker tools.".to_owned()),
    );
    let notion = DiscoverableTool::mcp(
        "notion_search",
        "mcp:notion000000000000000000",
        "Notion",
        Some("notion".to_owned()),
        Some("Workspace notes and pages.".to_owned()),
    );
    let declared: HashSet<String> = HashSet::from(["read_file".into(), "list_files".into(), "codemode".into()]);
    let render_for = |tools: &[DiscoverableTool]| {
        render_mcp_servers_section(tools, &McpServersSectionOptions { declared: declared.clone(), connecting: false })
    };
    let both_text = render_for(&[linear.clone(), notion]);
    let linear_only_text = render_for(&[linear]);
    let empty_text = render_for(&[]);
    assert!(empty_text.is_empty(), "no servers renders an empty section");

    let assembly = workspace_chat(Some("main"), ChatSystemPromptPermission::Ask, workspace_tools(), Vec::new());
    for &(wire, mid, _label) in WIRES {
        let mut h = PromptPrefixHarness::new(wire, mid);
        let section = Arc::new(Mutex::new(both_text.clone()));
        let section_for_hook = Arc::clone(&section);
        h.mcp_section = Some(Box::new(move || section_for_hook.lock().unwrap().clone()));

        let both =
            h.turn_with_assembly("Check the tracker and the notes.", &assembly, vec![text_reply("Done.").into()]).await;
        assert!(both[0].carries("Issue tracker tools.") && both[0].carries("Workspace notes and pages."));

        *section.lock().unwrap() = linear_only_text.clone();
        let linear_only = h.turn_with_assembly("Check the tracker.", &assembly, vec![text_reply("Done.").into()]).await;
        assert!(linear_only[0].carries("Issue tracker tools."));
        assert!(!linear_only[0].carries("Workspace notes and pages."), "the removed server is gone");
        assert_eq!(first_wire_mismatch(&both[0], &linear_only[0]).map(|(_, kind)| kind), Some("system"));

        *section.lock().unwrap() = empty_text.clone();
        let none = h.turn_with_assembly("Anything else?", &assembly, vec![text_reply("Done.").into()]).await;
        assert!(!none[0].carries("Issue tracker tools.") && !none[0].carries("Workspace notes and pages."));
        assert!(!none[0].carries("<mcp_servers>"), "no empty section is left behind");
        let (idx, _) =
            first_wire_mismatch(&linear_only[0], &none[0]).expect("removing the last server changes the wire");
        assert_eq!(linear_only[0].wire[idx].kind, "system");
    }
}

/// ts: each step of a tool loop extends the step before it
#[tokio::test]
async fn each_step_of_a_tool_loop_extends_the_step_before_it() {
    let assembly = workspace_chat(Some("main"), ChatSystemPromptPermission::Ask, workspace_tools(), Vec::new());
    let mut h = PromptPrefixHarness::new(API_ANTHROPIC_MESSAGES, false);
    let requests = h
        .turn_with_assembly(
            "Read both files.",
            &assembly,
            vec![
                tool_reply(&[("c1", "list_files", json!({}))]).into(),
                tool_reply(&[("c2", "read_file", json!({ "path": "a.ts" }))]).into(),
                text_reply("Done.").into(),
            ],
        )
        .await;
    assert_eq!(requests.len(), 3);
    for idx in 1..requests.len() {
        assert_eq!(first_wire_mismatch(&requests[idx - 1], &requests[idx]), None, "step {}", idx + 1);
    }
}

/// ts: a tool loaded in one turn is declared from the start of the next
#[tokio::test]
async fn a_tool_loaded_in_one_turn_is_declared_from_the_start_of_the_next() {
    let assembly =
        workspace_chat(Some("main"), ChatSystemPromptPermission::Ask, on_demand_workspace_tools(), Vec::new());
    let mut h = PromptPrefixHarness::new(API_ANTHROPIC_MESSAGES, false);
    let first = h
        .turn_with_assembly(
            "Classify the attachment.",
            &assembly,
            vec![
                tool_reply(&[("c1", "load_tools", json!({ "names": ["classify"] }))]).into(),
                tool_reply(&[("c2", "classify", json!({}))]).into(),
                text_reply("It is an invoice.").into(),
            ],
        )
        .await;
    let second =
        h.turn_with_assembly("And the next one?", &assembly, vec![text_reply("Also an invoice.").into()]).await;
    assert_eq!(first_wire_mismatch(first.last().unwrap(), &second[0]), None);
    assert!(second[0].carries("Returns one label from the configured set."), "the loaded tool stays declared");
}

/// ts: loading a tool mid-turn leaves the next step's prefix unchanged (${label})
#[tokio::test]
async fn loading_a_tool_mid_turn_leaves_the_next_steps_prefix_unchanged() {
    for &(wire, mid, _label) in WIRES {
        if !mid {
            continue;
        }
        let assembly =
            workspace_chat(Some("main"), ChatSystemPromptPermission::Ask, on_demand_workspace_tools(), Vec::new());
        let mut h = PromptPrefixHarness::new(wire, mid);
        let requests = load_classify(&mut h, &assembly).await;
        assert_eq!(requests.len(), 2);
        assert!(!requests[0].carries("Returns one label from the configured set."), "held back before loading");
        assert!(requests[1].carries("Returns one label from the configured set."), "declared once loaded");
        assert_eq!(first_wire_mismatch(&requests[0], &requests[1]), None);
    }
}

/// ts: a tool loaded on one turn leaves the next turn's tool list unchanged (${label})
///
/// The TS suite marks this case `todo` ("accepted limit (see 8a): the turn-start head collapse
/// folds the loaded tool into the head, one cache miss per tool load"), so it reports rather than
/// fails. The port keeps the case and asserts the behaviour the TS run accepts: the loaded tool
/// is still declared and nothing before it on the wire moved.
#[tokio::test]
async fn a_tool_loaded_on_one_turn_leaves_the_next_turns_tool_list_unchanged() {
    for &(wire, mid, _label) in WIRES {
        if !mid {
            continue;
        }
        let assembly =
            workspace_chat(Some("main"), ChatSystemPromptPermission::Ask, on_demand_workspace_tools(), Vec::new());
        let mut h = PromptPrefixHarness::new(wire, mid);
        let one = load_classify(&mut h, &assembly).await;
        let next_assembly =
            workspace_chat(Some("main"), ChatSystemPromptPermission::Ask, on_demand_workspace_tools(), Vec::new());
        let next =
            h.turn_with_assembly("And the next one?", &next_assembly, vec![text_reply("Invoice again.").into()]).await;
        assert!(next[0].carries("Returns one label from the configured set."), "still declared");
        let mismatch = first_wire_mismatch(one.last().unwrap(), &next[0]);
        assert!(
            mismatch.is_some(),
            "the accepted limit: the turn-start head collapse costs one cache miss per tool load ({_label})"
        );
        assert_ne!(mismatch.unwrap().0, 0, "the tool declarations themselves did not move ({_label})");
    }
}

/// ts: loading a tool mid-turn leaves the next step's prefix unchanged (Anthropic Messages)
///
/// TS marks this case `todo`: this wire folds a loaded tool into its one tool list, one cache
/// miss per tool load. The port asserts that accepted behaviour instead of the aspirational
/// prefix equality: the tool list is the segment that changes, and the loaded tool reaches the
/// next step.
#[tokio::test]
async fn loading_a_tool_mid_turn_leaves_the_next_steps_prefix_unchanged_anthropic_messages() {
    let assembly =
        workspace_chat(Some("main"), ChatSystemPromptPermission::Ask, on_demand_workspace_tools(), Vec::new());
    let mut h = PromptPrefixHarness::new(API_ANTHROPIC_MESSAGES, false);
    let requests = load_classify(&mut h, &assembly).await;
    assert_eq!(requests.len(), 2);
    assert!(requests[1].carries("Returns one label from the configured set."), "declared once loaded");
    assert_eq!(
        first_wire_mismatch(&requests[0], &requests[1]),
        Some((0, "tools")),
        "this wire folds the loaded tool into its one tool list"
    );
}

/// ts: a tool loaded on one turn leaves the next turn's tools on the wire unchanged (Anthropic Messages)
#[tokio::test]
async fn a_tool_loaded_on_one_turn_leaves_the_next_turns_tools_on_the_wire_unchanged_anthropic_messages() {
    let assembly =
        workspace_chat(Some("main"), ChatSystemPromptPermission::Ask, on_demand_workspace_tools(), Vec::new());
    let mut h = PromptPrefixHarness::new(API_ANTHROPIC_MESSAGES, false);
    let one = load_classify(&mut h, &assembly).await;
    let next_assembly =
        workspace_chat(Some("main"), ChatSystemPromptPermission::Ask, on_demand_workspace_tools(), Vec::new());
    let next =
        h.turn_with_assembly("And the next one?", &next_assembly, vec![text_reply("Invoice again.").into()]).await;
    assert!(next[0].carries("Returns one label from the configured set."), "still declared");
    assert_eq!(first_wire_mismatch(one.last().unwrap(), &next[0]).map(|(_, kind)| kind), None);
}

/// ts: a workspace without AGENTS.md adds no section, so turns stay stable
#[tokio::test]
async fn a_workspace_without_agents_md_adds_no_section_so_turns_stay_stable() {
    let (_dir, user_data, global, workspace) = temp_agents_roots("");
    let assembly = workspace_chat(Some("main"), ChatSystemPromptPermission::Ask, workspace_tools(), Vec::new());
    let mut h = PromptPrefixHarness::new(API_ANTHROPIC_MESSAGES, false);
    h.agents_roots = Some((user_data, global, workspace));
    let one = h
        .turn_with_assembly("Summarize the project.", &assembly, vec![text_reply("It is a small project.").into()])
        .await;
    let two = h.turn_with_assembly("Now list the files.", &assembly, vec![text_reply("Here they are.").into()]).await;
    assert_eq!(first_wire_mismatch(one.last().unwrap(), &two[0]), None);
}

/// ts: no message is edited in place once a request has carried it
#[tokio::test]
async fn no_message_is_edited_in_place_once_a_request_has_carried_it() {
    let (_dir, user_data, global, workspace) = temp_agents_roots("Use tabs for indentation.\n");
    let assembly = workspace_chat(Some("main"), ChatSystemPromptPermission::Ask, workspace_tools(), Vec::new());
    let mut h = PromptPrefixHarness::new(API_ANTHROPIC_MESSAGES, false);
    h.agents_roots = Some((user_data, global, workspace));
    h.mcp_section = Some(Box::new(mcp_section));
    let t1 = h
        .turn_with_assembly(
            "Read both files.",
            &assembly,
            vec![
                tool_reply(&[("c1", "list_files", json!({}))]).into(),
                tool_reply(&[("c2", "read_file", json!({ "path": "a.ts" }))]).into(),
                text_reply("Done.").into(),
            ],
        )
        .await;
    let t2 = h.turn_with_assembly("Check it again.", &assembly, vec![text_reply("Still fine.").into()]).await;
    let all: Vec<RecordedRequest> = t1.into_iter().chain(t2).collect();
    for idx in 1..all.len() {
        assert_eq!(first_wire_mismatch(&all[idx - 1], &all[idx]), None, "request {}", idx + 1);
    }
}

/// ts: a restarted app frames a chat's AGENTS.md section with the same bytes
#[tokio::test]
async fn a_restarted_app_frames_a_chats_agents_md_section_with_the_same_bytes() {
    let fixture = ts_fixture();
    let (_dir, user_data, global, workspace) = temp_agents_roots("Use tabs for indentation.\n");
    fs::write(
        user_data.join(PROMPT_SECTION_KEY_FILE),
        format!("{}\n", jget(&fixture, &["agentsSection", "fixedHexKey"]).as_str().unwrap()),
    )
    .unwrap();
    forget_prompt_section_device_keys();

    let assembly = workspace_chat(Some("main"), ChatSystemPromptPermission::Ask, workspace_tools(), Vec::new());
    async fn run_once(
        user_data: PathBuf,
        global: PathBuf,
        workspace: PathBuf,
        asm: &ChatPromptAssembly,
    ) -> RecordedRequest {
        let mut h = PromptPrefixHarness::new(API_ANTHROPIC_MESSAGES, false);
        h.agents_roots = Some((user_data, global, workspace));
        h.turn_with_assembly("Summarize the project.", asm, vec![text_reply("It is a small project.").into()])
            .await
            .into_iter()
            .next()
            .unwrap()
    }
    let before = run_once(user_data.clone(), global.clone(), workspace.clone(), &assembly).await;
    forget_prompt_section_device_keys();
    let after = run_once(user_data.clone(), global, workspace, &assembly).await;
    // The nonce is derived from the device key in the app data folder, as TS derives it.
    let nonce = agents_instruction_nonce(&chat_prompt_secret(
        &prompt_section_device_key(&user_data),
        jget(&fixture, &["agentsSection", "chatId"]).as_str().unwrap(),
    ));
    assert_eq!(nonce, jget(&fixture, &["agentsSection", "nonce"]).as_str().unwrap());
    assert!(after.carries("Use tabs for indentation."));
    assert!(after.carries(jget(&fixture, &["agentsSection", "initial"]).as_str().unwrap()));
    assert_eq!(first_wire_mismatch(&before, &after), None);
}

/// ts: AGENTS.md section is identical across turns (${label})
#[tokio::test]
async fn agents_md_section_is_identical_across_turns() {
    let fixture = ts_fixture();
    let (_dir, user_data, global, workspace) = temp_agents_roots("Use tabs for indentation.\n");
    fs::write(
        user_data.join(PROMPT_SECTION_KEY_FILE),
        format!("{}\n", jget(&fixture, &["agentsSection", "fixedHexKey"]).as_str().unwrap()),
    )
    .unwrap();
    forget_prompt_section_device_keys();

    let assembly = workspace_chat(Some("main"), ChatSystemPromptPermission::Ask, workspace_tools(), Vec::new());
    for &(wire, mid, _label) in WIRES {
        let mut h = PromptPrefixHarness::new(wire, mid);
        h.agents_roots = Some((user_data.clone(), global.clone(), workspace.clone()));
        let one = h
            .turn_with_assembly("Summarize the project.", &assembly, vec![text_reply("It is a small project.").into()])
            .await;
        let two =
            h.turn_with_assembly("Now list the files.", &assembly, vec![text_reply("Here they are.").into()]).await;
        assert!(two[0].carries("Use tabs for indentation."));
        assert_eq!(first_wire_mismatch(one.last().unwrap(), &two[0]), None);
    }
}

/// ts: an edited AGENTS.md is the first difference on the next turn (${label})
#[tokio::test]
async fn an_edited_agents_md_is_the_first_difference_on_the_next_turn() {
    let fixture = ts_fixture();
    let (_dir, user_data, global, workspace) = temp_agents_roots("Use tabs for indentation.\n");
    fs::write(
        user_data.join(PROMPT_SECTION_KEY_FILE),
        format!("{}\n", jget(&fixture, &["agentsSection", "fixedHexKey"]).as_str().unwrap()),
    )
    .unwrap();
    forget_prompt_section_device_keys();

    let assembly = workspace_chat(Some("main"), ChatSystemPromptPermission::Ask, workspace_tools(), Vec::new());
    for &(wire, mid, _label) in WIRES {
        fs::write(workspace.join("AGENTS.md"), "Use tabs for indentation.\n").unwrap();
        let mut h = PromptPrefixHarness::new(wire, mid);
        h.agents_roots = Some((user_data.clone(), global.clone(), workspace.clone()));
        let one = h
            .turn_with_assembly("Summarize the project.", &assembly, vec![text_reply("It is a small project.").into()])
            .await;
        fs::write(workspace.join("AGENTS.md"), "Use spaces for indentation.\n").unwrap();
        let two =
            h.turn_with_assembly("Now list the files.", &assembly, vec![text_reply("Here they are.").into()]).await;
        assert!(two[0].carries(jget(&fixture, &["agentsSection", "edited"]).as_str().unwrap()));
        assert!(!two[0].carries("Use tabs for indentation."));
        let diff = first_wire_mismatch(one.last().unwrap(), &two[0]);
        assert_eq!(diff.map(|(_, kind)| kind), Some("system"));
    }
}

/// ts: the harness names a changed base prompt as the first difference
#[tokio::test]
async fn the_harness_names_a_changed_base_prompt_as_the_first_difference() {
    let mut h = PromptPrefixHarness::new(API_ANTHROPIC_MESSAGES, false);
    let one = h
        .turn_with_system(
            "Summarize the project.",
            "Base prompt, version one.",
            workspace_tools(),
            vec![text_reply("It is a small project.").into()],
        )
        .await;
    let two = h
        .turn_with_system(
            "Now list the files.",
            "Base prompt, version two.",
            workspace_tools(),
            vec![text_reply("Here they are.").into()],
        )
        .await;
    let diff = first_wire_mismatch(one.last().unwrap(), &two[0]);
    assert_eq!(diff.map(|(_, kind)| kind), Some("system"));
}

/// ts: branch switch does not change system
#[tokio::test]
async fn branch_switch_does_not_change_system() {
    let fixture = ts_fixture();
    let mut h = PromptPrefixHarness::new(API_ANTHROPIC_MESSAGES, false);
    let one = h
        .turn_with_state(
            "Summarize the project.",
            false,
            Some("main"),
            ChatSystemPromptPermission::Ask,
            Vec::new(),
            vec![text_reply("It is a small project.").into()],
        )
        .await;
    let two = h
        .turn_with_state(
            "Now list the files.",
            false,
            Some("feature/login"),
            ChatSystemPromptPermission::Ask,
            Vec::new(),
            vec![text_reply("Here they are.").into()],
        )
        .await;
    assert_eq!(tail_of(&two[0]), jget(&fixture, &["stateUpdates", "branchSwitch"]).as_str().unwrap());
    // The base prompt TS renders for another branch and permission differs, which is why a
    // switch travels as a state update instead of a new system prompt.
    let switched =
        workspace_chat(Some("feature/login"), ChatSystemPromptPermission::Full, workspace_tools(), Vec::new());
    assert_eq!(switched.system_prompt, jget(&fixture, &["workspaceBasePrompt", "fullFeature"]).as_str().unwrap());
    assert_eq!(first_wire_mismatch(one.last().unwrap(), &two[0]), None);
}

/// ts: permission mode change does not change system
#[tokio::test]
async fn permission_mode_change_does_not_change_system() {
    let fixture = ts_fixture();
    let mut h = PromptPrefixHarness::new(API_ANTHROPIC_MESSAGES, false);
    let one = h
        .turn_with_state(
            "Summarize the project.",
            false,
            Some("main"),
            ChatSystemPromptPermission::Ask,
            Vec::new(),
            vec![text_reply("It is a small project.").into()],
        )
        .await;
    let two = h
        .turn_with_state(
            "Now list the files.",
            false,
            Some("main"),
            ChatSystemPromptPermission::Full,
            Vec::new(),
            vec![text_reply("Here they are.").into()],
        )
        .await;
    assert_eq!(tail_of(&two[0]), jget(&fixture, &["stateUpdates", "permFull"]).as_str().unwrap());
    assert!(two[0].carries("run commands directly"));
    assert_eq!(first_wire_mismatch(one.last().unwrap(), &two[0]), None);
}

/// ts: an added memory fact does not change system
#[tokio::test]
async fn an_added_memory_fact_does_not_change_system() {
    let fixture = ts_fixture();
    let mut h = PromptPrefixHarness::new(API_ANTHROPIC_MESSAGES, false);
    let f1 = mem_fact("m1", "Prefers short answers.");
    let f2 = mem_fact("m2", "Uses pnpm.");
    let one = h
        .turn_with_state(
            "Summarize the project.",
            false,
            Some("main"),
            ChatSystemPromptPermission::Ask,
            vec![memory_extension_from(vec![f1.clone()], Ok(vec![f1.clone()]))],
            vec![text_reply("It is a small project.").into()],
        )
        .await;
    let two = h
        .turn_with_state(
            "Now list the files.",
            false,
            Some("main"),
            ChatSystemPromptPermission::Ask,
            vec![memory_extension_from(vec![f1.clone(), f2.clone()], Ok(vec![f1, f2]))],
            vec![text_reply("Here they are.").into()],
        )
        .await;
    let tail = tail_of(&two[0]);
    assert_eq!(tail, jget(&fixture, &["stateUpdates", "memAdded"]).as_str().unwrap());
    assert!(!tail.contains("memory:m1"), "an unchanged fact is not repeated");
    assert_eq!(first_wire_mismatch(one.last().unwrap(), &two[0]), None);
}

/// ts: a forgotten memory fact never reaches a later request
#[tokio::test]
async fn a_forgotten_memory_fact_never_reaches_a_later_request() {
    let fixture = ts_fixture();
    let m1 = mem_fact("m1", "Prefers short answers.");
    let m2 = mem_fact("m2", "Uses pnpm.");
    let m3 = mem_fact("m3", "Deploys on Fridays.");
    let m4 = mem_fact("m4", "Deploys on Fridays.\nAsk before the release train.");

    let cases: [(&str, Vec<MemoryFact>, Vec<MemoryFact>, &str); 4] = [
        ("a head fact", vec![m1.clone(), m3.clone()], vec![m1.clone()], "Deploys on Fridays."),
        ("a fact an update added", vec![m1.clone(), m2.clone()], vec![m1.clone()], "Uses pnpm."),
        ("memory turned off", vec![m1.clone(), m3], Vec::new(), "Deploys on Fridays."),
        ("a fact stored across lines", vec![m1.clone(), m4], vec![m1.clone()], "release train"),
    ];

    for (label, before, after, forgotten) in cases {
        let mut h = PromptPrefixHarness::new(API_ANTHROPIC_MESSAGES, false);
        if label == "a fact an update added" {
            h.turn_with_state(
                "Start.",
                false,
                Some("main"),
                ChatSystemPromptPermission::Ask,
                vec![memory_extension_from(vec![m1.clone()], Ok(vec![m1.clone()]))],
                vec![text_reply("Done.").into()],
            )
            .await;
        }
        let learned = h
            .turn_with_state(
                "Remember this.",
                false,
                Some("main"),
                ChatSystemPromptPermission::Ask,
                vec![memory_extension_from(before.clone(), Ok(before))],
                vec![text_reply("Done.").into()],
            )
            .await;
        assert!(learned[0].carries(forgotten), "{label}: the fact reaches the request before the forget");

        let forgot = h
            .turn_with_state(
                "Forget it.",
                false,
                Some("main"),
                ChatSystemPromptPermission::Ask,
                vec![memory_extension_from(after.clone(), Ok(after.clone()))],
                vec![text_reply("Done.").into()],
            )
            .await;
        let later = h
            .turn_with_state(
                "And now?",
                false,
                Some("main"),
                ChatSystemPromptPermission::Ask,
                vec![memory_extension_from(after.clone(), Ok(after))],
                vec![text_reply("Done.").into()],
            )
            .await;
        assert!(!forgot[0].carries(forgotten), "{label}: the forget turn carries the forgotten fact");
        assert!(!later[0].carries(forgotten), "{label}: the next turn carries the forgotten fact");
        assert!(tail_of(&forgot[0]).contains("Removed facts, no longer approved, so do not rely on them:"));
        if label == "a head fact" {
            assert_eq!(tail_of(&forgot[0]), jget(&fixture, &["stateUpdates", "memRemoved"]).as_str().unwrap());
        }
        assert_eq!(
            first_wire_mismatch(&forgot[0], &later[0]),
            None,
            "{label}: the rebuilt head holds on the next turn"
        );
    }
}

/// ts: a fact the always-on cap pushes out is not a removal and does not change system
#[tokio::test]
async fn a_fact_the_always_on_cap_pushes_out_is_not_a_removal_and_does_not_change_system() {
    let fixture = ts_fixture();
    let mut h = PromptPrefixHarness::new(API_ANTHROPIC_MESSAGES, false);
    let mut stored = Vec::new();
    let mut requests = Vec::new();
    for n in 1..=7 {
        stored.insert(0, mem_fact(&format!("m{n}"), &format!("Fact number {n}.")));
        let always_on: Vec<MemoryFact> = stored.iter().take(6).cloned().collect();
        let reqs = h
            .turn_with_state(
                &format!("Turn {n}."),
                false,
                Some("main"),
                ChatSystemPromptPermission::Ask,
                vec![memory_extension_from(always_on, Ok(stored.clone()))],
                vec![text_reply("Done.").into()],
            )
            .await;
        requests.extend(reqs);
    }
    for idx in 1..requests.len() {
        assert_eq!(first_wire_mismatch(&requests[idx - 1], &requests[idx]), None, "request {}", idx + 1);
    }
    let seventh = tail_of(requests.last().unwrap());
    assert_eq!(seventh, jget(&fixture, &["stateUpdates", "memUnpinned"]).as_str().unwrap());

    let eighth = h
        .turn_with_state(
            "Turn 8.",
            false,
            Some("main"),
            ChatSystemPromptPermission::Ask,
            vec![memory_extension_from(stored.iter().take(6).cloned().collect(), Ok(stored.clone()))],
            vec![text_reply("Done.").into()],
        )
        .await;
    assert_eq!(first_wire_mismatch(requests.last().unwrap(), &eighth[0]), None);
    assert!(!tail_of(&eighth[0]).contains("<state_update>"));

    // Forgetting the pushed-out fact is a removal: system is rebuilt without it.
    let without_first: Vec<MemoryFact> = stored[..stored.len() - 1].to_vec();
    let forgot = h
        .turn_with_state(
            "Forget the first.",
            false,
            Some("main"),
            ChatSystemPromptPermission::Ask,
            vec![memory_extension_from(without_first.iter().take(6).cloned().collect(), Ok(without_first))],
            vec![text_reply("Done.").into()],
        )
        .await;
    assert!(!forgot[0].carries("Fact number 1."));
    assert!(tail_of(&forgot[0]).contains("Removed facts, no longer approved, so do not rely on them: [memory:m1]"));
}

/// ts: a store that cannot be read confirms no pushed-out fact, so it is treated as removed
#[tokio::test]
async fn a_store_that_cannot_be_read_confirms_no_pushed_out_fact_so_it_is_treated_as_removed() {
    let fixture = ts_fixture();
    let mut h = PromptPrefixHarness::new(API_ANTHROPIC_MESSAGES, false);
    let mut stored = Vec::new();
    for n in 1..=6 {
        stored.insert(0, mem_fact(&format!("m{n}"), &format!("Fact number {n}.")));
        h.turn_with_state(
            &format!("Turn {n}."),
            false,
            Some("main"),
            ChatSystemPromptPermission::Ask,
            vec![memory_extension_from(stored.iter().take(6).cloned().collect(), Ok(stored.clone()))],
            vec![text_reply("Done.").into()],
        )
        .await;
    }
    stored.insert(0, mem_fact("m7", "Fact number 7."));
    let seventh = h
        .turn_with_state(
            "Turn 7.",
            false,
            Some("main"),
            ChatSystemPromptPermission::Ask,
            vec![memory_extension_from(
                stored.iter().take(6).cloned().collect(),
                Err("The memory database is unreadable.".to_owned()),
            )],
            vec![text_reply("Done.").into()],
        )
        .await;
    assert!(!seventh[0].carries("Fact number 1."));
    assert_eq!(tail_of(&seventh[0]), jget(&fixture, &["stateUpdates", "memUnreadable"]).as_str().unwrap());
}

/// ts: a retried prompt the journal holds records no head without its state update
#[tokio::test]
async fn a_retried_prompt_the_journal_holds_records_no_head_without_its_state_update() {
    let mut h = PromptPrefixHarness::new(API_ANTHROPIC_MESSAGES, false);
    let both = vec![mem_fact("m1", "Prefers short answers."), mem_fact("m3", "Deploys on Fridays.")];
    h.turn_with_state(
        "Start.",
        false,
        Some("main"),
        ChatSystemPromptPermission::Ask,
        vec![memory_extension_from(both.clone(), Ok(both.clone()))],
        vec![text_reply("Done.").into()],
    )
    .await;
    h.turn_with_state(
        "Deploy today?",
        false,
        Some("main"),
        ChatSystemPromptPermission::Ask,
        vec![memory_extension_from(both.clone(), Ok(both.clone()))],
        vec![text_reply("Done.").into()],
    )
    .await;
    let held = h.journaled_state().await;
    let retried = h
        .turn_with_state(
            "",
            true,
            Some("main"),
            ChatSystemPromptPermission::Ask,
            vec![memory_extension_from(vec![both[0].clone()], Ok(vec![both[0].clone()]))],
            vec![text_reply("Done.").into()],
        )
        .await;
    assert!(!retried[0].carries("Deploys on Fridays."));
    assert_eq!(h.journaled_state().await, held);

    let next = h
        .turn_with_state(
            "And now?",
            false,
            Some("main"),
            ChatSystemPromptPermission::Ask,
            vec![memory_extension_from(vec![both[0].clone()], Ok(vec![both[0].clone()]))],
            vec![text_reply("Done.").into()],
        )
        .await;
    assert!(!next[0].carries("Deploys on Fridays."));
    assert!(tail_of(&next[0]).contains("Removed facts, no longer approved, so do not rely on them: [memory:m3]"));
    assert_ne!(h.journaled_state().await.head, held.head);
}

/// ts: after a permission mode change the next request states the mode the approval gate enforces
#[tokio::test]
async fn after_a_permission_mode_change_the_next_request_states_the_mode_the_approval_gate_enforces() {
    let fixture = ts_fixture();
    let gate_for = |mode: ApprovalMode, mac_granted: bool| {
        decide(
            &GateContext {
                mode: Some(mode),
                judge: Some(true),
                ..GateContext::new(GateSurface::Workspace, GateAccess::Ask)
            },
            &GateAction {
                tool_name: "run_command".to_owned(),
                mac: Some(true),
                mac_class: Some(MacGrantClass::Shell),
                mac_granted: Some(mac_granted),
                consequential: Some(true),
                ..GateAction::default()
            },
        )
    };
    assert!(matches!(gate_for(ApprovalMode::Ask, false), GateDecision::Ask { .. }));
    assert!(matches!(gate_for(ApprovalMode::Never, true), GateDecision::Allow { .. }));

    let mut h = PromptPrefixHarness::new(API_ANTHROPIC_MESSAGES, false);
    let one = h
        .turn_with_state(
            "Run the tests.",
            false,
            Some("main"),
            ChatSystemPromptPermission::Ask,
            Vec::new(),
            vec![text_reply("Done.").into()],
        )
        .await;
    let two = h
        .turn_with_state(
            "Run them again.",
            false,
            Some("main"),
            ChatSystemPromptPermission::Full,
            Vec::new(),
            vec![text_reply("Done.").into()],
        )
        .await;
    let three = h
        .turn_with_state(
            "Once more.",
            false,
            Some("main"),
            ChatSystemPromptPermission::Ask,
            Vec::new(),
            vec![text_reply("Done.").into()],
        )
        .await;
    assert!(one[0].carries("The user must approve each file write and shell command before it runs."));
    assert_eq!(tail_of(&two[0]), jget(&fixture, &["stateUpdates", "permFull"]).as_str().unwrap());
    assert_eq!(tail_of(&three[0]), jget(&fixture, &["stateUpdates", "permAsk"]).as_str().unwrap());
    assert_eq!(first_wire_mismatch(&one[0], &two[0]), None);
    assert_eq!(first_wire_mismatch(&two[0], &three[0]), None);
}

/// ts: a composed workspace turn sends its stable head as the fourth Anthropic breakpoint
#[test]
fn a_composed_workspace_turn_sends_its_stable_head_as_the_fourth_anthropic_breakpoint() {
    let fixture = ts_fixture();
    let mem_ext = memory_extension_from(
        vec![mem_fact("m1", "Prefers short answers.")],
        Ok(vec![mem_fact("m1", "Prefers short answers.")]),
    );
    let assembly = workspace_chat(Some("main"), ChatSystemPromptPermission::Ask, workspace_tools(), vec![mem_ext]);
    assert_eq!(assembly.system_prompt, jget(&fixture, &["assembledWithMemory", "systemPrompt"]).as_str().unwrap());
    assert_eq!(
        assembly.stable_head.as_deref(),
        Some(jget(&fixture, &["assembledWithMemory", "stableHead"]).as_str().unwrap())
    );
    assert_eq!(
        assembly.prompt_sections.memory,
        jget(&fixture, &["assembledWithMemory", "memorySection"]).as_str().unwrap()
    );

    let mut registry = StableHeadRegistry::new();
    registry.remember("stable-head-wiring", assembly.stable_head.as_deref());

    let model = aiden_pi_ai::catalog::builtin_model("anthropic", "claude-sonnet-4-5")
        .or_else(|| aiden_pi_ai::catalog::builtin_models("anthropic").into_iter().next())
        .unwrap();
    let ctx = Context {
        system_prompt: Some(assembly.system_prompt.clone()),
        messages: vec![Message::User(aiden_pi_ai::UserMessage {
            content: MessageContent::Text("Synthetic wiring check".to_owned()),
            timestamp: 1.0,
        })],
        tools: Some(assembly.tools_for(&[], &[], &[]).iter().map(|t| tool_declaration(t)).collect()),
    };
    let opts = SimpleStreamOptions {
        api_key: Some("offline-fixture".to_owned()),
        session_id: Some("stable-head-wiring".to_owned()),
        ..SimpleStreamOptions::default()
    };
    let http = anthropic_messages::build_request(&model, &ctx, &opts).unwrap();
    let payload: Value = aiden_json::parse(&http.body).unwrap();
    let rewritten = with_stable_head_breakpoint(&payload, registry.head_for(Some("stable-head-wiring"))).unwrap();

    assert_eq!(anthropic_cache_breakpoints(&rewritten), MAX_ANTHROPIC_CACHE_BREAKPOINTS);
    assert_eq!(jget(&rewritten, &["system"]), jget(&fixture, &["assembledWithMemory", "anthropicSystemBlocks"]));
}

/// ts: a remote-audience turn and a turn on this computer (${label})
#[tokio::test]
async fn a_remote_audience_turn_and_a_turn_on_this_computer() {
    use aiden_extensions::chat_turn_tool_policy::{
        COMPUTER_USE_TOOL_NAME, ChatToolSurface, ChatTurnAudience, ChatTurnAudienceOptions, ChatTurnAudienceParams,
        HOOKS_TOOL_NAME, WORKSPACE_ARTIFACT_TOOL_NAME, chat_tool_offers, chat_turn_audience_for,
        chat_turn_tool_refusal,
    };
    use aiden_extensions::generative_ui::{GenerativeUiExtensionOptions, create_generative_ui_extension_runtime};
    use aiden_genui_core::visual_routing::DesignCanvasState;

    let build_visuals = |from_phone: bool| {
        create_generative_ui_extension_runtime(GenerativeUiExtensionOptions {
            workspace_root: None,
            artifact_namespace: "ns".to_owned(),
            existing_chat_html_bytes: 0,
            existing_chat_html_count: 0,
            existing_chat_ui_count: 0,
            prefer_artifact_this_turn: false,
            on_request: false,
            remote_audience: from_phone,
            design_canvas: DesignCanvasState::Off,
            workspace_artifacts: false,
            images: false,
            on_artifact: Arc::new(|_, _, _, _| Ok(true)),
            on_ui_visual: Some(Arc::new(|_, _| Ok(true))),
        })
    };

    let workspace_surface = ChatToolSurface {
        usage_source: Some("chat".into()),
        bot: false,
        assistant: false,
        harness_provider: false,
        ..Default::default()
    };
    // `chatTools(workspaceSurface)`: the chat's own tools that only an attended turn on this
    // computer may run.
    let chat_tools = |surface: &ChatToolSurface| {
        let mut tools = workspace_tools();
        tools.push(codemode_tool());
        tools.push(TestTool::admitted(COMPUTER_USE_TOOL_NAME, "Operate the computer and return a screenshot.", "ok"));
        tools.push(TestTool::admitted(
            WORKSPACE_ARTIFACT_TOOL_NAME,
            "Create, refresh or run a workspace artifact.",
            "ok",
        ));
        if chat_tool_offers(surface).hooks {
            tools.push(TestTool::admitted(HOOKS_TOOL_NAME, "List, propose and test this chat's hooks.", "ok"));
        }
        tools
    };
    // `createAidenAppTools({ liveState, open? })` declares the same five tools from either audience
    // ("Declaring the tools reads neither; only a call does"). The desktop builds them
    // (`aiden_desktop::app_controls`), which this crate cannot depend on, so they are declared here
    // with the TS names and descriptions.
    let app_tools = |_from_phone: bool| {
        [
            (
                "aiden_help",
                "Read bounded offline installed product documentation. Use for questions about Aiden, its agent, features, privacy or settings.",
            ),
            (
                "aiden_get_state",
                "Read real current preferences and their exact target/scope, availability and app control policy.",
            ),
            (
                "aiden_show_controls",
                "Show real interactive settings in chat. Use when users ask to see settings or how to configure a feature. Displaying a panel changes nothing.",
            ),
            (
                "aiden_open",
                "Open a supported Settings section in the Aiden Agent window that asked. Report opened only after the renderer confirms navigation. This grants no feature or OS permission.",
            ),
            (
                "aiden_set_preference",
                "Set one exact preference after an explicit user request and a fresh aiden_get_state read. Workspace Memory, enablement or Ask policy needs a foreground control click. Do not toggle by guessing or widen workspace/host scope.",
            ),
        ]
        .into_iter()
        .map(|(name, description)| TestTool::admitted(name, description, "ok"))
        .collect::<Vec<_>>()
    };

    let head = |from_phone: bool| {
        let rt = build_visuals(from_phone);
        let mut tools = chat_tools(&workspace_surface);
        tools.extend(app_tools(from_phone));
        tools.extend(rt.extension.tools().into_iter().map(AdmittedTool::new));
        let ext = PromptExtension {
            id: rt.extension.id().to_owned(),
            system_prompt: rt.extension.system_prompt(),
            volatile_system_prompt: None,
            tools: Vec::new(),
            skills: Vec::new(),
            approved_facts_reader: None,
        };
        let assembly = workspace_chat(Some("main"), ChatSystemPromptPermission::Ask, tools, vec![ext]);
        (assembly, rt.turn_note)
    };

    let (desktop_asm, desktop_note) = head(false);
    let (phone_asm, phone_note) = head(true);
    assert!(desktop_note.is_none());
    let phone_note_text = phone_note.expect("remote audience produces a turn note");

    let wires = WIRES.iter().copied().chain([(API_GOOGLE_GENERATIVE_AI, false, "Google Generative AI")]);
    for (wire, mid_system, label) in wires {
        let mut h = PromptPrefixHarness::new(wire, mid_system);
        let one = h.turn_with_assembly("Check the repo.", &desktop_asm, vec![text_reply("Checked.").into()]).await;
        let note_msg = aiden_chat_orchestration::prompt::turn_note_message(&[phone_note_text.as_str()], 2000.0)
            .expect("remote turn note message");
        let two = h
            .turn_inner(
                "Check from phone.",
                false,
                Some(&phone_asm),
                None,
                None,
                Some(vec![note_msg]),
                vec![text_reply("Checked from phone.").into()],
            )
            .await;
        let prev = one.last().unwrap();
        let curr = &two[0];
        assert_eq!(
            first_wire_mismatch(prev, curr),
            None,
            "{label}: the phone audience rides after the prompt, not in system"
        );
        assert_eq!(
            transcript_difference_source(prev, curr),
            None,
            "{label}: the phone audience rides after the prompt, not in system"
        );
        let texts = curr.user_texts();
        let last_user = texts.last().map(String::as_str).unwrap_or("");
        assert!(
            last_user.contains("<turn_note>")
                && last_user.contains("still image")
                && last_user.contains("</turn_note>"),
            "{label}: unexpected turn note: {last_user}"
        );
        assert!(curr.carries(COMPUTER_USE_TOOL_NAME), "{label}: Computer Use stays declared");
    }

    let phone_audience = chat_turn_audience_for(
        &ChatTurnAudienceOptions { visual_audience: Some("remote".to_owned()), ..Default::default() },
        &ChatTurnAudienceParams::default(),
    );
    let from_phone = chat_turn_tool_refusal(workspace_surface.clone(), phone_audience);
    let ws_refusal = from_phone(WORKSPACE_ARTIFACT_TOOL_NAME, &Value::Null).unwrap();
    assert!(ws_refusal.contains("not available in this turn") && ws_refusal.contains("paired device"));
    let hooks_refusal = from_phone(HOOKS_TOOL_NAME, &Value::Null).unwrap();
    assert!(hooks_refusal.contains("paired device"));
    let cu_refusal = from_phone(COMPUTER_USE_TOOL_NAME, &Value::Null).unwrap();
    assert!(cu_refusal.contains("not available in this turn") && cu_refusal.contains("paired device"));

    let attended = ChatTurnAudience::default();
    assert_eq!(chat_turn_tool_refusal(workspace_surface, attended)(WORKSPACE_ARTIFACT_TOOL_NAME, &Value::Null), None);
}

/// ts: a paired device without question prompts and a turn on this computer
#[tokio::test]
async fn a_paired_device_without_question_prompts_and_a_turn_on_this_computer() {
    use aiden_composer_core::ask_user_question::ASK_USER_QUESTION_TOOL_NAME;
    use aiden_extensions::ask_user_question::{
        AskUserQuestionExtensionScope, create_ask_user_question_extension, should_enable_ask_user_question_extension,
    };
    use aiden_extensions::chat_turn_tool_policy::{
        ChatToolSurface, ChatTurnAudience, ChatTurnAudienceOptions, ChatTurnAudienceParams, chat_turn_audience_for,
        chat_turn_tool_refusal,
    };

    let questions_tool = |renderer_owner: bool, remote_owner: bool, excluded: bool| -> Vec<AdmittedTool> {
        let declared = should_enable_ask_user_question_extension(&AskUserQuestionExtensionScope {
            usage_source: Some("chat".into()),
            interaction_surface: None,
            assistant_mode: false,
            bot_bound: false,
            renderer_owner,
            remote_owner,
            excluded,
        });
        if declared {
            let ext =
                create_ask_user_question_extension(Arc::new(|_, _, _, _| Box::pin(async { panic!("never asked") })));
            ext.tools().into_iter().map(AdmittedTool::new).collect()
        } else {
            Vec::new()
        }
    };

    let mut tools_desktop = workspace_tools();
    tools_desktop.extend(questions_tool(true, false, false));
    let mut tools_phone = workspace_tools();
    tools_phone.extend(questions_tool(false, true, false));

    let asm_desktop = workspace_chat(Some("main"), ChatSystemPromptPermission::Ask, tools_desktop, Vec::new());
    let asm_phone = workspace_chat(Some("main"), ChatSystemPromptPermission::Ask, tools_phone, Vec::new());

    let mut h = PromptPrefixHarness::new(API_ANTHROPIC_MESSAGES, false);
    let one = h.turn_with_assembly("Check the repo.", &asm_desktop, vec![text_reply("Checked.").into()]).await;
    let two =
        h.turn_with_assembly("Check from phone.", &asm_phone, vec![text_reply("Checked from phone.").into()]).await;

    let prev = one.last().unwrap();
    let curr = &two[0];
    assert!(curr.carries(ASK_USER_QUESTION_TOOL_NAME), "the question tool stays declared");
    assert_eq!(first_wire_mismatch(prev, curr), None, "tool list and prefix stay identical");

    let workspace_surface = ChatToolSurface {
        usage_source: Some("chat".into()),
        bot: false,
        assistant: false,
        harness_provider: false,
        ..Default::default()
    };
    let phone_audience = chat_turn_audience_for(
        &ChatTurnAudienceOptions { question_prompts_unavailable: true, ..Default::default() },
        &ChatTurnAudienceParams::default(),
    );
    let refusal =
        chat_turn_tool_refusal(workspace_surface.clone(), phone_audience)(ASK_USER_QUESTION_TOOL_NAME, &Value::Null);
    let refusal_text = refusal.expect("phone without question prompts must refuse ask_user_question");
    assert!(refusal_text.contains("not available in this turn"));
    assert!(refusal_text.contains("question prompts"));

    let attended = ChatTurnAudience::default();
    assert_eq!(chat_turn_tool_refusal(workspace_surface, attended)(ASK_USER_QUESTION_TOOL_NAME, &Value::Null), None);
}

/// ts: a workspace chat with inline visuals On request: a /visualize turn and a plain turn
#[tokio::test]
async fn a_workspace_chat_with_inline_visuals_on_request_a_visualize_turn_and_a_plain_turn() {
    use aiden_extensions::chat_turn_tool_policy::InlineVisualsMode;
    use aiden_extensions::generative_ui::{
        GenerativeUiExtensionOptions, GenerativeUiExtensionScope, create_generative_ui_extension_runtime,
        should_enable_generative_ui_extension,
    };
    use aiden_genui_core::visual_routing::DesignCanvasState;

    let build_visuals = |visualize: bool| {
        let scope = GenerativeUiExtensionScope {
            usage_source: Some("chat".to_owned()),
            assistant_mode: false,
            permission: "ask".to_owned(),
            excluded: false,
            inline_visuals: Some(aiden_extensions::generative_ui::GenerativeUiInlineVisuals::OnRequest),
            ..Default::default()
        };
        assert!(should_enable_generative_ui_extension(&scope), "On request declares the drawing tools on every turn");
        create_generative_ui_extension_runtime(GenerativeUiExtensionOptions {
            workspace_root: None,
            artifact_namespace: "ns".to_owned(),
            existing_chat_html_bytes: 0,
            existing_chat_html_count: 0,
            existing_chat_ui_count: 0,
            prefer_artifact_this_turn: visualize,
            on_request: true,
            remote_audience: false,
            design_canvas: DesignCanvasState::Off,
            workspace_artifacts: false,
            images: false,
            on_artifact: Arc::new(|_, _, _, _| Ok(true)),
            on_ui_visual: Some(Arc::new(|_, _| Ok(true))),
        })
    };

    let plain_rt = build_visuals(false);
    let vis_rt = build_visuals(true);

    let mut plain_tools = workspace_tools();
    plain_tools.extend(plain_rt.extension.tools().into_iter().map(AdmittedTool::new));
    let mut vis_tools = workspace_tools();
    vis_tools.extend(vis_rt.extension.tools().into_iter().map(AdmittedTool::new));

    let plain_ext = PromptExtension {
        id: plain_rt.extension.id().to_owned(),
        system_prompt: plain_rt.extension.system_prompt(),
        volatile_system_prompt: None,
        tools: Vec::new(),
        skills: Vec::new(),
        approved_facts_reader: None,
    };
    let vis_ext = PromptExtension {
        id: vis_rt.extension.id().to_owned(),
        system_prompt: vis_rt.extension.system_prompt(),
        volatile_system_prompt: None,
        tools: Vec::new(),
        skills: Vec::new(),
        approved_facts_reader: None,
    };

    let asm_plain = workspace_chat(Some("main"), ChatSystemPromptPermission::Ask, plain_tools, vec![plain_ext]);
    let asm_vis = workspace_chat(Some("main"), ChatSystemPromptPermission::Ask, vis_tools, vec![vis_ext]);

    let mut h = PromptPrefixHarness::new(API_ANTHROPIC_MESSAGES, false);
    let one = h.turn_with_assembly("Check the repo.", &asm_plain, vec![text_reply("Checked.").into()]).await;
    let note_msg =
        aiden_chat_orchestration::prompt::turn_note_message(&[vis_rt.turn_note.as_deref().unwrap_or("")], 2000.0)
            .expect("visualize turn note");
    let two = h
        .turn_inner(
            "Now list the files.",
            false,
            Some(&asm_vis),
            None,
            None,
            Some(vec![note_msg]),
            vec![text_reply("Listed.").into()],
        )
        .await;

    let prev = one.last().unwrap();
    let curr = &two[0];
    assert_eq!(
        first_wire_mismatch(prev, curr),
        None,
        "tools and system are the same; /visualize rides after the prompt"
    );
    assert!(curr.carries("render_artifact"), "the drawing tools stay declared");

    use aiden_extensions::chat_turn_tool_policy::{
        ChatToolSurface, ChatTurnAudienceOptions, ChatTurnAudienceParams, chat_turn_audience_for,
        chat_turn_tool_refusal,
    };
    let workspace_surface = ChatToolSurface {
        usage_source: Some("chat".into()),
        bot: false,
        assistant: false,
        harness_provider: false,
        ..Default::default()
    };
    let plain_audience = chat_turn_audience_for(
        &ChatTurnAudienceOptions::default(),
        &ChatTurnAudienceParams { inline_visuals: Some(InlineVisualsMode::OnRequest), ..Default::default() },
    );
    let refusal = chat_turn_tool_refusal(workspace_surface.clone(), plain_audience)("render_artifact", &Value::Null);
    let refusal_text = refusal.expect("plain On request turn refuses render_artifact");
    assert!(refusal_text.contains("not available in this turn") && refusal_text.contains("/visualize"));

    let vis_audience = chat_turn_audience_for(
        &ChatTurnAudienceOptions::default(),
        &ChatTurnAudienceParams { inline_visuals: Some(InlineVisualsMode::OnRequest), visualize: true },
    );
    assert_eq!(chat_turn_tool_refusal(workspace_surface, vis_audience)("render_artifact", &Value::Null), None);
}

/// ts: a turn's hook context is journaled after its prompt and later turns keep it (${label})
#[tokio::test]
async fn a_turns_hook_context_is_journaled_after_its_prompt_and_later_turns_keep_it() {
    let context = aiden_hooks::hook_turn_context_text(&[Some("ticket: OPS-12")]).expect("hook turn context");
    let assembly = workspace_chat(Some("main"), ChatSystemPromptPermission::Ask, workspace_tools(), Vec::new());
    for &(wire, mid, _label) in WIRES {
        let mut h = PromptPrefixHarness::new(wire, mid);
        let one = h
            .turn_inner(
                "Summarize the project.",
                false,
                Some(&assembly),
                None,
                None,
                Some(vec![aiden_hooks::hook_context_message(&context, 1_000.0)]),
                vec![text_reply("It is a small project.").into()],
            )
            .await;
        let two =
            h.turn_with_assembly("Now list the files.", &assembly, vec![text_reply("Here they are.").into()]).await;
        assert_eq!(first_wire_mismatch(one.last().unwrap(), &two[0]), None);
        let texts = two[0].user_texts();
        assert_eq!(texts.first().map(String::as_str), Some("Summarize the project."));
        assert_eq!(texts.get(1).map(String::as_str), Some(context.as_str()));
        assert_eq!(texts.last().map(String::as_str), Some("Now list the files."));
    }
}

/// ts: a goal's kickoff rides after the person's objective, and its round keeps the chat's prefix
#[tokio::test]
async fn a_goals_kickoff_rides_after_the_persons_objective_and_its_round_keeps_the_chats_prefix() {
    let created = aiden_goals::create_goal(aiden_goals::CreateGoalInput {
        id: "goal".to_owned(),
        chat_id: "chat".to_owned(),
        objective: "Make the tests pass".to_owned(),
        source: aiden_goals::GoalSource::Slash,
        boot: "boot".to_owned(),
        now: 1,
        check: None,
    })
    .expect("goal");
    let kickoff_text = aiden_goals::goal_kickoff_note(aiden_goals::GoalText::from(&created));
    let kickoff_msg = aiden_chat_orchestration::prompt::turn_note_message(&[kickoff_text.as_str()], 1_000.0)
        .expect("kickoff turn note");
    let round = aiden_goals::goal_round_start_request(
        "chat",
        &aiden_goals::OwedTurnContext {
            provider_id: "provider".to_owned(),
            model: "model".to_owned(),
            ..aiden_goals::OwedTurnContext::default()
        },
        "round",
    );
    assert!(round.options.goal_round);
    let assembly = workspace_chat(Some("main"), ChatSystemPromptPermission::Ask, workspace_tools(), Vec::new());
    let mut h = PromptPrefixHarness::new(API_ANTHROPIC_MESSAGES, false);
    let one = h
        .turn_inner(
            "Make the tests pass",
            false,
            Some(&assembly),
            None,
            None,
            Some(vec![kickoff_msg]),
            vec![text_reply("Working on it.").into()],
        )
        .await;
    let two =
        h.turn_with_assembly("Keep going · round 2 of 50.", &assembly, vec![text_reply("All pass.").into()]).await;
    assert_eq!(first_wire_mismatch(one.last().unwrap(), &two[0]), None);
    let texts = two[0].user_texts();
    assert!(
        texts.iter().any(|t| {
            t.contains("<turn_note>") && t.contains("<untrusted_objective>") && t.contains("Make the tests pass")
        }),
        "the kickoff stays in the history"
    );
}

/// ts: in a compacted chat, pausing, Needs you and resuming a goal leave the requests' bytes alone; Done drops the reminder once
#[test]
fn in_a_compacted_chat_pausing_needs_you_and_resuming_a_goal_leave_the_requests_bytes_alone_done_drops_the_reminder_once()
 {
    let created = aiden_goals::create_goal(aiden_goals::CreateGoalInput {
        id: "goal".to_owned(),
        chat_id: "chat".to_owned(),
        objective: "Make the tests pass".to_owned(),
        source: aiden_goals::GoalSource::Slash,
        boot: "boot".to_owned(),
        now: 1,
        check: None,
    })
    .expect("goal");
    let state = aiden_chat_orchestration::prompt::ChatTurnState {
        branch: Some("main".to_owned()),
        permission: ChatSystemPromptPermission::Ask,
        memory: String::new(),
        canvas: String::new(),
        approved: None,
    };
    let compacted = vec![
        AgentMessage::CompactionSummary(aiden_agent_core::CompactionSummaryMessage {
            summary: "Earlier rounds fixed the parser.".to_owned(),
            tokens_before: 10.0,
            timestamp: 4.0,
        }),
        AgentMessage::user_text("Keep going.", 5.0),
    ];
    let request = |g: &aiden_goals::GoalRecordV1| {
        let reminder = aiden_goals::goal_reminder_for(Some(g));
        serde_json::to_string(&aiden_chat_orchestration::prompt::chat_state_request_messages(
            &state,
            &state,
            reminder.as_deref(),
            &compacted,
        ))
        .expect("json")
    };
    let active = created;
    let paused = aiden_goals::pause_goal(&active, 2, aiden_goals::GoalCause::Person, None);
    let needs_you = aiden_goals::goal_prompt_unanswered(&active, 3);
    let resumed = aiden_goals::resume_goal(&paused, 4, "boot");
    let sent_active = request(&active);
    assert!(sent_active.contains("Make the tests pass"));
    assert_eq!(request(&paused), sent_active);
    assert_eq!(request(&needs_you), sent_active);
    assert_eq!(request(&resumed), sent_active);
    let done = aiden_goals::apply_goal_verdict(
        &active,
        Some(&aiden_goals::GoalVerdict {
            verdict: aiden_goals::GoalVerdictKind::Done,
            reason: "All green.".to_owned(),
        }),
        aiden_goals::GoalRoundActivity { tool_calls: 1, new_text_chars: 0 },
        5,
    )
    .goal;
    assert_eq!(done.status, aiden_goals::GoalStatus::Done);
    assert_eq!(request(&done), serde_json::to_string(&compacted).expect("json"));
}

/// ts: an unattended follow-up declares the chat's tools and refuses what nobody can approve
#[tokio::test]
async fn an_unattended_follow_up_declares_the_chats_tools_and_refuses_what_nobody_can_approve() {
    use aiden_extensions::chat_turn_tool_policy::{
        ChatToolSurface, ChatTurnAudienceOptions, ChatTurnAudienceParams, chat_tool_offers,
        chat_turn_args_tool_refusal, chat_turn_audience_for, chat_turn_tool_refusal, first_turn_tool_refusal,
    };

    let workspace_surface = ChatToolSurface {
        usage_source: Some("chat".into()),
        bot: false,
        assistant: false,
        harness_provider: false,
        ..Default::default()
    };
    let follow_up_surface = ChatToolSurface { usage_source: Some("chat".into()), ..workspace_surface.clone() };
    let follow_up_audience = chat_turn_audience_for(
        &ChatTurnAudienceOptions { unattended: true, ..Default::default() },
        &ChatTurnAudienceParams::default(),
    );
    let attended = chat_turn_audience_for(&ChatTurnAudienceOptions::default(), &ChatTurnAudienceParams::default());

    let hooks_tool = || TestTool::admitted("hooks", "List, propose and test this chat's hooks.", "ok");
    let computer_use_tool = || TestTool::admitted("computer_use", "Drive the computer.", "ok");
    let subagent_tool = || TestTool::admitted("subagent", "Start a focused subagent.", "ok");

    let build_tools = |surface: &ChatToolSurface| {
        let offers = chat_tool_offers(surface);
        let mut tools = workspace_tools();
        tools.push(codemode_tool());
        tools.push(computer_use_tool());
        if offers.hooks {
            tools.push(hooks_tool());
        }
        tools.push(subagent_tool());
        tools
    };

    let asm_one =
        workspace_chat(Some("main"), ChatSystemPromptPermission::Ask, build_tools(&workspace_surface), Vec::new());
    let asm_two =
        workspace_chat(Some("main"), ChatSystemPromptPermission::Ask, build_tools(&follow_up_surface), Vec::new());

    let mut h = PromptPrefixHarness::new(API_ANTHROPIC_MESSAGES, false);
    let one = h.turn_with_assembly("Summarize the project.", &asm_one, vec![text_reply("Summary.").into()]).await;
    let two = h.turn_with_assembly("Now list the files.", &asm_two, vec![text_reply("Files.").into()]).await;
    let prev = one.last().unwrap();
    let curr = &two[0];

    assert_eq!(first_wire_mismatch(prev, curr), None);
    assert!(curr.carries("List, propose and test this chat's hooks."), "hooks stays declared");
    assert!(curr.carries("Start a focused subagent"), "the subagent tool stays declared");

    let refuse = first_turn_tool_refusal(Arc::new(std::sync::RwLock::new(vec![
        chat_turn_tool_refusal(follow_up_surface, follow_up_audience.clone()),
        chat_turn_args_tool_refusal(follow_up_audience),
    ])));
    for name in ["hooks", "computer_use"] {
        let msg = refuse(name, &Value::Null).unwrap_or_default();
        assert!(msg.contains("not available in this turn") && msg.contains("follow-up"), "{name}: {msg}");
    }
    let subagent_launch = refuse("subagent", &json!({})).unwrap_or_default();
    assert!(
        subagent_launch.contains("cannot launch") && subagent_launch.contains("follow-up"),
        "subagent launch refused: {subagent_launch}"
    );
    assert_eq!(refuse("subagent", &json!({ "action": "status" })), None, "subagent status stays allowed");
    assert_eq!(refuse("read_file", &json!({})), None);

    let refuse_attended = first_turn_tool_refusal(Arc::new(std::sync::RwLock::new(vec![
        chat_turn_tool_refusal(workspace_surface, attended.clone()),
        chat_turn_args_tool_refusal(attended),
    ])));
    for name in ["hooks", "computer_use", "subagent"] {
        assert_eq!(refuse_attended(name, &json!({})), None, "{name}");
    }
}

/// ts: an unattended follow-up in a chat with connectors keeps the chat's connector section
#[tokio::test]
async fn an_unattended_follow_up_in_a_chat_with_connectors_keeps_the_chats_connector_section() {
    use aiden_chat_orchestration::prompt::sections::MCP_SERVERS_SECTION;
    use aiden_chat_orchestration::prompt::{ChatMcpServersSection, journaled_mcp_servers_section, turn_note_message};

    let linear_discoverable = || {
        DiscoverableTool::mcp(
            "mcp_linear_list",
            "mcp:linear",
            "Linear",
            Some("linear".to_owned()),
            Some("Issue tracker tools.".to_owned()),
        )
    };

    let mut base_tools = workspace_tools();
    base_tools.push(codemode_tool());
    let follow_up_tools = base_tools.clone();
    assert!(!follow_up_tools.iter().any(|t| t.name() == "mcp_linear_list"));

    let asm_attended = workspace_chat(Some("main"), ChatSystemPromptPermission::Ask, base_tools, Vec::new());
    let asm_follow_up =
        workspace_chat(Some("main"), ChatSystemPromptPermission::Ask, follow_up_tools.clone(), Vec::new());

    let mut h = PromptPrefixHarness::new(API_ANTHROPIC_MESSAGES, false);

    // Turn 1: attended turn builds and journals the mcp_servers section.
    let declared: HashSet<String> = ["codemode".to_owned()].into_iter().collect();
    let mut section_one = ChatMcpServersSection::new(
        Box::new(move || vec![linear_discoverable()]),
        declared,
        None,
        None,
        false,
        Some(Box::new(|| 0.0)),
    );
    let rendered_one = {
        let msgs = section_one.apply(Vec::new());
        msgs.first()
            .and_then(|m| match m {
                AgentMessage::System(s) => {
                    s.sections.as_ref().and_then(|o| o.get(MCP_SERVERS_SECTION)).and_then(Value::as_str)
                }
                _ => None,
            })
            .unwrap_or_default()
            .to_owned()
    };
    assert!(rendered_one.contains("Issue tracker tools."));
    h.mcp_section = Some(Box::new(move || rendered_one.clone()));
    let one = h.turn_with_assembly("Summarize the project.", &asm_attended, vec![text_reply("Summary.").into()]).await;
    section_one.record(&*h.session).await.expect("record mcp section");

    // Turn 2: unattended follow-up withholds connectors, reuses journaled section, appends turn note.
    let branch = h.session.branch().await.unwrap();
    let journaled = journaled_mcp_servers_section(&branch);
    let mut section_two =
        ChatMcpServersSection::new(Box::new(Vec::new), HashSet::new(), None, journaled, true, Some(Box::new(|| 0.0)));
    let rendered_two = {
        let msgs = section_two.apply(Vec::new());
        msgs.first()
            .and_then(|m| match m {
                AgentMessage::System(s) => {
                    s.sections.as_ref().and_then(|o| o.get(MCP_SERVERS_SECTION)).and_then(Value::as_str)
                }
                _ => None,
            })
            .unwrap_or_default()
            .to_owned()
    };
    let note = turn_note_message(&[section_two.turn_note()], 2_000.0).expect("withheld connectors turn note");
    h.mcp_section = Some(Box::new(move || rendered_two.clone()));
    let two = h
        .turn_inner(
            "Now list the files.",
            false,
            Some(&asm_follow_up),
            None,
            None,
            Some(vec![note]),
            vec![text_reply("Files.").into()],
        )
        .await;

    let prev = one.last().unwrap();
    let curr = &two[0];
    assert!(prev.carries("Issue tracker tools."), "the attended turn lists the connector");
    assert_eq!(first_wire_mismatch(prev, curr), None);
    let texts = curr.user_texts();
    assert_eq!(texts.get(texts.len() - 2).map(String::as_str), Some("Now list the files."));
    let last_text = texts.last().map(String::as_str).unwrap_or_default();
    assert!(
        last_text.contains("<turn_note>")
            && last_text.contains("not connected for this follow-up")
            && last_text.contains("</turn_note>"),
        "expected withheld connectors turn note, got: {last_text}"
    );
    assert!(!follow_up_tools.iter().any(|t| t.name() == "mcp_linear_list"), "the listed connector cannot be called");
}

/// ts: a chat that never connected a server shows no connector section on its follow-up
#[tokio::test]
async fn a_chat_that_never_connected_a_server_shows_no_connector_section_on_its_follow_up() {
    use aiden_chat_orchestration::prompt::{ChatMcpServersSection, journaled_mcp_servers_section, turn_note_message};

    let asm = workspace_chat(Some("main"), ChatSystemPromptPermission::Ask, workspace_tools(), Vec::new());
    let mut h = PromptPrefixHarness::new(API_ANTHROPIC_MESSAGES, false);

    let mut section_one =
        ChatMcpServersSection::new(Box::new(Vec::new), HashSet::new(), None, None, false, Some(Box::new(|| 0.0)));
    let _ = section_one.apply(Vec::new());
    let one = h.turn_with_assembly("Summarize the project.", &asm, vec![text_reply("Summary.").into()]).await;
    section_one.record(&*h.session).await.expect("record empty mcp section");

    let branch = h.session.branch().await.unwrap();
    let journaled = journaled_mcp_servers_section(&branch);
    let mut section_two =
        ChatMcpServersSection::new(Box::new(Vec::new), HashSet::new(), None, journaled, true, Some(Box::new(|| 0.0)));
    let _ = section_two.apply(Vec::new());
    let following = turn_note_message(&[section_two.turn_note()], 2_000.0).map(|m| vec![m]);
    let two = h
        .turn_inner("Now list the files.", false, Some(&asm), None, None, following, vec![text_reply("Files.").into()])
        .await;

    assert_eq!(first_wire_mismatch(one.last().unwrap(), &two[0]), None);
    assert!(!two[0].carries("not connected for this follow-up"), "no note when no connector is listed");
}

/// ts: the turn a settled run owes its chat declares the chat's tools and refuses what needs a window
#[tokio::test]
async fn the_turn_a_settled_run_owes_its_chat_declares_the_chats_tools_and_refuses_what_needs_a_window() {
    use std::collections::BTreeSet;

    use aiden_chat_orchestration::admission::OwedChatInput;
    use aiden_chat_orchestration::owed_turns::{OwedTurnContext, OwedTurnPlan, owed_turn_start_request};
    use aiden_extensions::chat_turn_tool_policy::{
        ChatToolSurface, ChatTurnAudienceOptions, ChatTurnAudienceParams, ChatTurnOwnerScope, chat_tool_offers,
        chat_turn_audience_for, chat_turn_tool_refusal, declares_app_tools, declares_window_tools,
        windowless_chat_turn,
    };

    let plan = OwedTurnPlan {
        chat_id: "chat".to_owned(),
        settled_stream_id: "run".to_owned(),
        stop_origin: None::<()>,
        context: OwedTurnContext {
            provider_id: "provider".to_owned(),
            model: "model".to_owned(),
            ..OwedTurnContext::default()
        },
        inputs: vec![OwedChatInput { message_id: "queued".to_owned(), hook_context: None }],
    };
    let owed = owed_turn_start_request(&plan, "owed");

    let desktop_scope = ChatTurnOwnerScope {
        window: true,
        remote: false,
        usage_source: Some("chat".into()),
        assistant_mode: false,
        bot_bound: false,
        interaction_surface: None,
    };
    let owed_scope = ChatTurnOwnerScope {
        window: false,
        remote: false,
        usage_source: Some(owed.options.usage_source.to_owned()),
        assistant_mode: false,
        bot_bound: false,
        interaction_surface: None,
    };
    assert!(windowless_chat_turn(&owed_scope));
    assert!(!windowless_chat_turn(&desktop_scope));

    let workspace_surface = ChatToolSurface {
        usage_source: Some("chat".into()),
        bot: false,
        assistant: false,
        harness_provider: false,
        ..Default::default()
    };

    let window_gated_tools = |scope: &ChatTurnOwnerScope, excluded: &BTreeSet<String>| {
        let mut tools = Vec::new();
        if declares_window_tools(scope) {
            tools.push(TestTool::admitted("browser_open", "Open a page in the in-app browser.", "ok"));
            tools.push(TestTool::admitted("device_list", "List the Simulator devices.", "ok"));
            tools.push(TestTool::admitted("canvas_place_frame", "Place a frame on the design canvas.", "ok"));
        }
        if declares_app_tools(scope, false, !excluded.contains("schedule_task")) {
            tools.push(TestTool::admitted("aiden_open", "Open an Aiden surface.", "ok"));
        }
        tools.retain(|t| !excluded.contains(t.name()));
        tools
    };

    let owned_turn_tools = |scope: &ChatTurnOwnerScope, allow_cu: bool, excluded: &BTreeSet<String>| {
        let mut tools = workspace_tools();
        tools.push(codemode_tool());
        if allow_cu {
            tools.push(TestTool::admitted("computer_use", "Drive the computer.", "ok"));
        }
        tools.push(TestTool::admitted("workspace_artifact", "Save an artifact.", "ok"));
        let surface = ChatToolSurface {
            usage_source: scope.usage_source.clone(),
            excluded_tool_names: excluded.clone(),
            ..workspace_surface.clone()
        };
        if chat_tool_offers(&surface).hooks {
            tools.push(TestTool::admitted("hooks", "List, propose and test this chat's hooks.", "ok"));
        }
        if declares_window_tools(scope) && !excluded.contains("ask_user_question") {
            tools.push(TestTool::admitted("ask_user_question", "Ask the person a question with choices.", "ok"));
        }
        tools.extend(window_gated_tools(scope, excluded));
        tools
    };

    let empty = BTreeSet::new();
    let owed_excluded: BTreeSet<String> = owed.options.exclude_tool_names.iter().cloned().collect();
    let asm_desktop = workspace_chat(
        Some("main"),
        ChatSystemPromptPermission::Ask,
        owned_turn_tools(&desktop_scope, true, &empty),
        Vec::new(),
    );
    let asm_owed = workspace_chat(
        Some("main"),
        ChatSystemPromptPermission::Ask,
        owned_turn_tools(&owed_scope, true, &owed_excluded),
        Vec::new(),
    );

    let mut h = PromptPrefixHarness::new(API_ANTHROPIC_MESSAGES, false);
    let one = h.turn_with_assembly("Summarize the project.", &asm_desktop, vec![text_reply("Summary.").into()]).await;
    let two = h.turn_with_assembly("Now list the files.", &asm_owed, vec![text_reply("Files.").into()]).await;
    assert_eq!(first_wire_mismatch(one.last().unwrap(), &two[0]), None);
    for description in ["List, propose and test this chat's hooks.", "Ask the person a question"] {
        assert!(two[0].carries(description), "{description}");
    }

    let window_only: BTreeSet<String> =
        window_gated_tools(&owed_scope, &owed_excluded).into_iter().map(|t| t.name().to_owned()).collect();
    for name in ["browser_open", "device_list", "aiden_open", "canvas_place_frame"] {
        assert!(window_only.contains(name), "the owed turn declares {name}");
    }
    let mut owed_audience = chat_turn_audience_for(
        &ChatTurnAudienceOptions { windowless: windowless_chat_turn(&owed_scope), ..Default::default() },
        &ChatTurnAudienceParams::default(),
    );
    owed_audience.window_only_tool_names = Some(Arc::new(std::sync::RwLock::new(window_only.clone())));
    let refuse = chat_turn_tool_refusal(workspace_surface.clone(), owed_audience);
    for name in ["computer_use", "hooks", "ask_user_question", "todo", "advisor"]
        .into_iter()
        .chain(window_only.iter().map(String::as_str))
    {
        let msg = refuse(name, &Value::Null).unwrap_or_default();
        assert!(msg.contains("not available in this turn") && msg.contains("no window owns it"), "{name}: {msg}");
    }
    for name in ["read_file", "workspace_artifact", "subagent"] {
        assert_eq!(refuse(name, &Value::Null), None, "{name}");
    }
    let refuse_attended = chat_turn_tool_refusal(
        workspace_surface,
        chat_turn_audience_for(
            &ChatTurnAudienceOptions { windowless: windowless_chat_turn(&desktop_scope), ..Default::default() },
            &ChatTurnAudienceParams::default(),
        ),
    );
    for name in ["computer_use", "hooks", "ask_user_question"] {
        assert_eq!(refuse_attended(name, &Value::Null), None, "{name}");
    }
}

/// ts: a scheduled run in a chat, then a turn on this computer: the desktop turn keeps the chat's tools
#[tokio::test]
async fn a_scheduled_run_in_a_chat_then_a_turn_on_this_computer_the_desktop_turn_keeps_the_chats_tools() {
    use aiden_extensions::chat_turn_tool_policy::{
        ChatToolSurface, ChatTurnOwnerScope, chat_tool_offers, declares_window_tools, windowless_chat_turn,
    };

    let desktop_scope = ChatTurnOwnerScope {
        window: true,
        remote: false,
        usage_source: Some("chat".into()),
        assistant_mode: false,
        bot_bound: false,
        interaction_surface: None,
    };
    let scheduled_scope = ChatTurnOwnerScope {
        window: false,
        remote: false,
        usage_source: Some("schedule".into()),
        assistant_mode: false,
        bot_bound: false,
        interaction_surface: None,
    };
    // A scheduled run keeps its own tool policy; it is not a windowless chat turn.
    assert!(!windowless_chat_turn(&scheduled_scope));

    let owned_turn_tools = |scope: &ChatTurnOwnerScope, allow_cu: bool| {
        let mut tools = workspace_tools();
        tools.push(codemode_tool());
        if allow_cu {
            tools.push(TestTool::admitted("computer_use", "Drive the computer.", "ok"));
        }
        let surface = ChatToolSurface {
            usage_source: scope.usage_source.clone(),
            bot: false,
            assistant: false,
            harness_provider: false,
            ..Default::default()
        };
        if chat_tool_offers(&surface).hooks {
            tools.push(TestTool::admitted("hooks", "List, propose and test this chat's hooks.", "ok"));
        }
        if declares_window_tools(scope) {
            tools.push(TestTool::admitted("ask_user_question", "Ask the person a question with choices.", "ok"));
        }
        tools
    };

    let desktop_tools = owned_turn_tools(&desktop_scope, true);
    let scheduled_tools = owned_turn_tools(&scheduled_scope, false);
    assert!(desktop_tools.iter().any(|t| t.name() == "hooks"));
    assert!(desktop_tools.iter().any(|t| t.name() == "computer_use"));
    assert!(!scheduled_tools.iter().any(|t| t.name() == "hooks"));
    assert!(!scheduled_tools.iter().any(|t| t.name() == "computer_use"));

    let asm_desktop = workspace_chat(Some("main"), ChatSystemPromptPermission::Ask, desktop_tools, Vec::new());
    let asm_scheduled = workspace_chat(Some("main"), ChatSystemPromptPermission::Ask, scheduled_tools, Vec::new());

    let mut h = PromptPrefixHarness::new(API_ANTHROPIC_MESSAGES, false);
    let first = h
        .turn_with_assembly("Summarize the project.", &asm_desktop, vec![text_reply("It is a small project.").into()])
        .await;
    let run =
        h.turn_with_assembly("Check the build.", &asm_scheduled, vec![text_reply("The build passes.").into()]).await;
    let desktop =
        h.turn_with_assembly("Now list the files.", &asm_desktop, vec![text_reply("Here they are.").into()]).await;

    assert!(!run[0].carries("computer_use"), "the scheduled run withholds Computer Use");
    assert!(!run[0].carries("List, propose and test this chat's hooks."), "the scheduled run withholds hooks");
    // The desktop turn after it reads the cache the chat's earlier desktop turn wrote.
    assert_eq!(first_wire_mismatch(first.last().unwrap(), &desktop[0]), None);
}

/// `promptSectionLabel`: a section name without its per-generation nonce.
fn prompt_section_label(name: &str) -> String {
    let is_uuid = |tail: &str| {
        tail.len() == 36
            && tail.char_indices().all(|(index, ch)| match index {
                8 | 13 | 18 | 23 => ch == '-',
                _ => ch.is_ascii_hexdigit(),
            })
    };
    let stem = if name.len() >= 36 && is_uuid(&name[name.len() - 36..]) {
        name[..name.len() - 36].trim_end_matches('-')
    } else {
        name
    };
    if stem.is_empty() { "section".to_owned() } else { stem.to_owned() }
}

/// `messageWireShape`: the fields of a message a provider serializes (no usage or timestamps).
fn message_wire_shape(message: &Message) -> String {
    match message {
        Message::System(system) => {
            format!("system{:?}{:?}{:?}{:?}", system.content, system.sections, system.tools_added, system.tools_removed)
        }
        Message::User(user) => format!("user{:?}", user.content),
        Message::Assistant(assistant) => format!("assistant{:?}", assistant.content),
        Message::ToolResult(result) => format!(
            "toolResult{:?}{:?}{:?}{:?}",
            result.tool_call_id, result.tool_name, result.is_error, result.content
        ),
    }
}

/// `comparePromptRequests(previous, current).transcript?.source` (`diffPromptPrefix` over the
/// request transcripts' fingerprints; the harness keeps one model and retention).
fn transcript_difference_source(previous: &RecordedRequest, current: &RecordedRequest) -> Option<String> {
    type Fingerprint = (String, Vec<(String, String)>, Vec<String>);
    let fingerprint = |messages: &[Message]| -> Fingerprint {
        let (leading, history) = match messages.split_first() {
            Some((Message::System(system), rest)) => (Some(system), rest),
            _ => (None, messages),
        };
        let tools = format!("{:?}", leading.and_then(|system| system.tools_added.clone()).unwrap_or_default());
        let system = leading
            .map(|system| {
                let mut out = vec![("base".to_owned(), format!("{:?}", system.content))];
                if let Some(sections) = &system.sections {
                    for (name, value) in sections.iter() {
                        out.push((prompt_section_label(name), aiden_json::to_string(value)));
                    }
                }
                out
            })
            .unwrap_or_default();
        (tools, system, history.iter().map(message_wire_shape).collect())
    };
    let (before_tools, before_system, before_messages) = fingerprint(&previous.messages);
    let (after_tools, after_system, after_messages) = fingerprint(&current.messages);
    if before_tools != after_tools {
        return Some("tools".to_owned());
    }
    for index in 0..before_system.len().max(after_system.len()) {
        let (before, after) = (before_system.get(index), after_system.get(index));
        if before == after {
            continue;
        }
        let name = after.or(before).map(|(name, _)| name.clone()).unwrap_or_default();
        return Some(format!("system:{name}"));
    }
    for (index, before) in before_messages.iter().enumerate() {
        let Some(after) = after_messages.get(index) else { break };
        if before != after {
            return Some("messages".to_owned());
        }
    }
    None
}

/// `mcpServerTool(serverId, label, description, output)`: a codemode-callable MCP search tool
/// carrying its server's discovery record and `markMcpAgentTool` identity.
fn mcp_server_tool(server_id: &str, label: &str, description: &str, output: &str) -> Arc<dyn AgentTool> {
    Arc::new(CallbackTool {
        name: format!("{server_id}_search"),
        description: format!("Search {label}."),
        reply: output.to_owned(),
        codemode: Some(true),
        discovery: Some(aiden_agent_core::ToolDiscoveryMetadata {
            namespace: format!("mcp:{server_id:0<24}"),
            label: label.to_owned(),
            alias: Some(server_id.to_owned()),
            description: Some(description.to_owned()),
            instructions: None,
        }),
        identity: Some((server_id.to_owned(), "search".to_owned())),
        on_call: None,
    })
}

/// A text tool with optional codemode/discovery/identity facts and a hook run on each call.
struct CallbackTool {
    name: String,
    description: String,
    reply: String,
    codemode: Option<bool>,
    discovery: Option<aiden_agent_core::ToolDiscoveryMetadata>,
    identity: Option<(String, String)>,
    on_call: Option<Arc<dyn Fn() + Send + Sync>>,
}

#[async_trait]
impl AgentTool for CallbackTool {
    fn name(&self) -> &str {
        &self.name
    }
    fn label(&self) -> &str {
        &self.name
    }
    fn description(&self) -> &str {
        &self.description
    }
    fn parameters(&self) -> &Value {
        static SCHEMA: std::sync::LazyLock<Value> =
            std::sync::LazyLock::new(|| json!({ "type": "object", "properties": {} }));
        &SCHEMA
    }
    fn codemode(&self) -> Option<bool> {
        self.codemode
    }
    fn discovery(&self) -> Option<aiden_agent_core::ToolDiscoveryMetadata> {
        self.discovery.clone()
    }
    fn mcp_identity(&self) -> Option<(String, String)> {
        self.identity.clone()
    }
    async fn execute(
        &self,
        _tool_call_id: &str,
        _arguments: Object,
        _signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        if let Some(on_call) = &self.on_call {
            on_call();
        }
        Ok(AgentToolResult::text(self.reply.clone()))
    }
}

/// `createPiCodemodeTool({ tools: () => harness.callableTools(), executeTool: (...args) =>
/// harness.executeNestedToolCall(...args), settled: async () => {} })`.
struct HarnessCodemodeHost {
    runtime: Arc<Mutex<Option<RuntimeHarness>>>,
}

impl aiden_agent_runtime::codemode::PiCodemodeHost for HarnessCodemodeHost {
    fn tools(&self) -> Vec<Arc<dyn AgentTool>> {
        self.runtime.lock().unwrap().as_ref().map(RuntimeHarness::callable_tools).unwrap_or_default()
    }

    fn execute_tool(
        &self,
        parent_tool_call_id: String,
        name: String,
        args: Value,
        signal: CancelSignal,
    ) -> aiden_agent_runtime::codemode::CodemodeExecuteFuture {
        let runtime = self.runtime.lock().unwrap().clone();
        Box::pin(async move {
            let runtime = runtime.expect("the turn's runtime exists while codemode runs");
            match runtime.execute_nested_tool_call(&parent_tool_call_id, &name, args, signal).await {
                Ok(outcome) => outcome,
                Err(error) => aiden_agent_runtime::codemode::CodemodeToolOutcome {
                    result: AgentToolResult::text(error),
                    is_error: true,
                },
            }
        })
    }

    fn settled(&self, _signal: CancelSignal) -> Option<aiden_agent_runtime::tool_discovery::DiscoverySettledFuture> {
        Some(Box::pin(async { Ok(()) }))
    }
}

/// ts: an MCP server admitted mid-turn is callable at once and joins the section at the next turn (${label})
#[tokio::test]
async fn an_mcp_server_admitted_mid_turn_is_callable_at_once_and_joins_the_section_at_the_next_turn() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let connecting_note = "More services may still be connecting";
    // `wires`, Gemini included: it folds every system message into `systemInstruction`.
    let wires = WIRES.iter().copied().chain([(API_GOOGLE_GENERATIVE_AI, false, "Google Generative AI")]);
    for (wire, mid, label) in wires {
        // Discovery that finishes past the admission window lands between two steps of a turn.
        // The server is callable at once through codemode; the section keeps the turn-start render
        // (with its note that more services may connect) until the next user turn.
        let linear = mcp_server_tool("linear", "Linear", "Issue tracker tools.", "ok");
        let notion = mcp_server_tool("notion", "Notion", "Workspace notes and pages.", "Found the release page.");
        let admitted = Arc::new(AtomicBool::new(false));
        let admitted_by_wait = Arc::clone(&admitted);
        let wait_for_build: Arc<dyn AgentTool> = Arc::new(CallbackTool {
            name: "wait_for_build".to_owned(),
            description: "Wait for the build to finish.".to_owned(),
            reply: "ok".to_owned(),
            codemode: None,
            discovery: None,
            identity: None,
            on_call: Some(Arc::new(move || admitted_by_wait.store(true, Ordering::SeqCst))),
        });
        let mut harness = PromptPrefixHarness::new(wire, mid);
        let (late_admitted, pending_admitted, late_notion) =
            (Arc::clone(&admitted), Arc::clone(&admitted), Arc::clone(&notion));
        harness.late_mcp = Some(LateMcp {
            tools: Arc::new(move || {
                if late_admitted.load(Ordering::SeqCst) { vec![Arc::clone(&late_notion)] } else { Vec::new() }
            }),
            pending: Arc::new(move || usize::from(!pending_admitted.load(Ordering::SeqCst))),
        });
        let codemode = aiden_agent_runtime::codemode::create_pi_codemode_tool(Arc::new(HarnessCodemodeHost {
            runtime: Arc::clone(&harness.runtime),
        }));
        let admitted_tools = |tools: Vec<Arc<dyn AgentTool>>| -> Vec<AdmittedTool> {
            let mut out = workspace_tools();
            // As the MCP manager admits a server tool for codemode (`markMcpAgentTool`, `codemode: true`).
            out.extend(tools.into_iter().map(|tool| match discoverable(&*tool).discovery {
                Some(discovery) => AdmittedTool::new(tool).with_codemode(true).with_mcp_discovery(discovery),
                None => AdmittedTool::new(tool),
            }));
            out
        };
        let one = harness
            .turn_with_assembly(
                "Wait for the build, then find the release page.",
                &workspace_chat(
                    Some("main"),
                    ChatSystemPromptPermission::Ask,
                    admitted_tools(vec![Arc::clone(&codemode), Arc::clone(&wait_for_build), Arc::clone(&linear)]),
                    Vec::new(),
                ),
                vec![
                    tool_reply(&[("c1", "wait_for_build", json!({}))]).into(),
                    tool_reply(&[("c2", "codemode", json!({ "code": "text(await tools.notion_search({}));" }))]).into(),
                    text_reply("Found it.").into(),
                ],
            )
            .await;
        assert_eq!(one.len(), 3, "{label}");
        assert!(one[0].carries("Issue tracker tools."), "{label}: the admitted server is in the section");
        assert!(one[0].carries(connecting_note), "{label}: the section says more services may still connect");
        assert!(
            one[2].carries("Found the release page."),
            "{label}: the late server answered a codemode call mid-turn"
        );
        assert!(
            !one[2].carries("Workspace notes and pages."),
            "{label}: the late server waits for the next turn's section"
        );
        assert_eq!(first_wire_mismatch(&one[0], &one[1]), None, "{label}");
        assert_eq!(transcript_difference_source(&one[0], &one[1]), None, "{label}");
        assert_eq!(first_wire_mismatch(&one[1], &one[2]), None, "{label}");
        assert_eq!(transcript_difference_source(&one[1], &one[2]), None, "{label}");
        let two = harness
            .turn_with_assembly(
                "Now add a page about it.",
                &workspace_chat(
                    Some("main"),
                    ChatSystemPromptPermission::Ask,
                    admitted_tools(vec![codemode, wait_for_build, linear, notion]),
                    Vec::new(),
                ),
                vec![text_reply("Added.").into()],
            )
            .await;
        assert!(two[0].carries("Workspace notes and pages."), "{label}: the next turn's section lists the late server");
        assert!(!two[0].carries(connecting_note), "{label}: nothing is still connecting");
        assert_eq!(
            transcript_difference_source(one.last().unwrap(), &two[0]).as_deref(),
            Some("system:mcp-servers"),
            "{label}"
        );
    }
}

/// ts: screenshots leave earlier messages unchanged until the ninth, which cuts them to the newest three
#[tokio::test]
async fn screenshots_leave_earlier_messages_unchanged_until_the_ninth_which_cuts_them_to_the_newest_three() {
    use aiden_agent_core::{AgentToolResult, CancelSignal, ToolFailure, ToolUpdates};
    use aiden_chat_orchestration::generation::OLDER_COMPUTER_SCREENSHOT_NOTE;
    use aiden_pi_ai::{Content, ImageContent};
    use base64::Engine as _;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct ScreenshotTool {
        count: Arc<AtomicUsize>,
    }

    #[async_trait::async_trait]
    impl AgentTool for ScreenshotTool {
        fn name(&self) -> &str {
            "computer_use"
        }
        fn label(&self) -> &str {
            "computer_use"
        }
        fn description(&self) -> &str {
            "Look at the screen."
        }
        fn parameters(&self) -> &Value {
            static SCHEMA: std::sync::LazyLock<Value> = std::sync::LazyLock::new(
                || json!({ "type": "object", "properties": { "action": { "type": "string" } } }),
            );
            &SCHEMA
        }
        async fn execute(
            &self,
            _tool_call_id: &str,
            _arguments: aiden_json::Object,
            _signal: CancelSignal,
            _updates: ToolUpdates,
        ) -> Result<AgentToolResult, ToolFailure> {
            let n = self.count.fetch_add(1, Ordering::SeqCst) + 1;
            let data = base64::engine::general_purpose::STANDARD.encode(format!("png-{n}"));
            Ok(AgentToolResult {
                content: vec![Content::Image(ImageContent { data, mime_type: "image/png".to_owned() })],
                details: None,
                structured_content: None,
                is_error: Some(false),
                usage: None,
                terminate: None,
            })
        }
    }

    let count = Arc::new(AtomicUsize::new(0));
    let tool = AdmittedTool::new(Arc::new(ScreenshotTool { count: Arc::clone(&count) }));
    let asm = workspace_chat(Some("main"), ChatSystemPromptPermission::Ask, vec![tool], Vec::new());

    let mut h = PromptPrefixHarness::new(API_ANTHROPIC_MESSAGES, false);
    let mut responses: Vec<FauxStep> = (0..10)
        .map(|i| {
            let id = format!("cu-{i}");
            tool_reply(&[(id.as_str(), "computer_use", json!({ "action": format!("look-{i}") }))]).into()
        })
        .collect();
    responses.push(text_reply("Done.").into());

    let requests = h.turn_with_assembly("Check the screen ten times.", &asm, responses).await;
    assert_eq!(requests.len(), 11);
    assert_eq!(count.load(Ordering::SeqCst), 10);

    let png = |n: usize| base64::engine::general_purpose::STANDARD.encode(format!("png-{n}"));
    let carried = |req: &RecordedRequest| -> Vec<usize> { (1..=10).filter(|&n| req.carries(&png(n))).collect() };

    for index in 1..requests.len() {
        let mismatch = first_wire_mismatch(&requests[index - 1], &requests[index]);
        if index == 9 {
            assert_eq!(mismatch.map(|(_, k)| k), Some("messages"), "the cut edits an earlier message");
        } else {
            assert_eq!(mismatch, None, "request {}", index + 1);
        }
    }
    assert_eq!(carried(&requests[8]), vec![1, 2, 3, 4, 5, 6, 7, 8]);
    assert_eq!(carried(&requests[9]), vec![7, 8, 9], "the cut keeps the newest three");
    assert_eq!(carried(&requests[10]), vec![7, 8, 9, 10]);
    assert!(requests[10].carries(OLDER_COMPUTER_SCREENSHOT_NOTE), "a cut screenshot leaves its note");
}

/// ts: ${label}: two design turns whose DESIGN.md counts differ send the same system prompt and tools
#[tokio::test]
async fn two_design_turns_whose_design_md_counts_differ_send_the_same_system_prompt_and_tools() {
    use aiden_chat_orchestration::prompt::{
        DESIGN_CANVAS_EXTENSION_ID, DESIGN_LIVE_KILL_SWITCH, DesignAppRootsResult, DesignMdOffers, DesignMdReader,
        DesignMdSummary, DesignMdTurn, DesignMdTurnDeps, DesignPromptMode, create_design_md_turn, design_live_enabled,
        design_mode_prompt_section, with_canvas_status_note,
    };
    use aiden_core::EnvSnapshot;

    // Live flag defaults on when `AIDEN_DESIGN_LIVE` is unset and respects the kill switch.
    let live = design_live_enabled(&EnvSnapshot::empty());
    assert!(live);
    assert!(!design_live_enabled(&EnvSnapshot::from_pairs([(DESIGN_LIVE_KILL_SWITCH, "0")])));

    // A linter stand-in: each line starting with `warn` is one warning.
    let counting_lint = Arc::new(|content: &str| {
        let warnings = content.split('\n').filter(|line| line.starts_with("warn")).count();
        Ok(DesignMdSummary { errors: 0, warnings, infos: 0 })
    });

    for &(wire, mid, label) in &WIRES[..2] {
        let workspace = tempfile::tempdir().expect("temp workspace");
        let design_md_path = workspace.path().join("DESIGN.md");
        fs::write(&design_md_path, "---\nname: App\n---\nwarn one\n").unwrap();

        let reader = Arc::new(DesignMdReader::new(counting_lint.clone()));
        let offers = Arc::new(DesignMdOffers::new());
        let app_roots = Arc::new(|_: &std::path::Path| DesignAppRootsResult { roots: vec![".".to_owned()], more: 0 });
        let design_turn = || {
            create_design_md_turn(DesignMdTurnDeps {
                workspace_root: workspace.path().to_path_buf(),
                reader: Arc::clone(&reader),
                offers: Arc::clone(&offers),
                app_roots: app_roots.clone(),
                offerable: false,
                ask_offered: false,
            })
        };
        let head = |turn: &DesignMdTurn| {
            let canvas_tool = TestTool::admitted("canvas_read", "Read the design canvas.", "ok");
            workspace_chat(
                Some("main"),
                ChatSystemPromptPermission::Ask,
                workspace_tools(),
                vec![PromptExtension {
                    id: DESIGN_CANVAS_EXTENSION_ID.to_owned(),
                    system_prompt: Some(design_mode_prompt_section(live, DesignPromptMode::Limited)),
                    volatile_system_prompt: None,
                    tools: vec![canvas_tool, AdmittedTool::new(turn.tool())],
                    skills: Vec::new(),
                    approved_facts_reader: None,
                }],
            )
        };
        let note_for =
            |sentence: &str, ts: f64| with_canvas_status_note(&[], &format!("1 page, 0 frames. {sentence}"), ts).0;

        let first = design_turn();
        let first_sentence = first.status_sentence();
        fs::write(&design_md_path, "---\nname: App\n---\nwarn one\nwarn two\nwarn three\n").unwrap();
        let second = design_turn();
        let second_sentence = second.status_sentence();
        assert_eq!(first_sentence, r#"DESIGN.md: "DESIGN.md" (0 errors, 1 warning)."#, "{label}");
        assert_eq!(second_sentence, r#"DESIGN.md: "DESIGN.md" (0 errors, 3 warnings)."#, "{label}");

        let first_head = head(&first);
        let second_head = head(&second);
        assert_eq!(
            second_head.system_prompt, first_head.system_prompt,
            "{label}: the assembled system prompt is byte-identical"
        );

        let mut harness = PromptPrefixHarness::new(wire, mid);
        let one = harness
            .turn_inner(
                "Summarize the project.",
                false,
                Some(&first_head),
                None,
                None,
                Some(note_for(&first_sentence, 1_100.0)),
                vec![text_reply("It is a small project.").into()],
            )
            .await;
        let two = harness
            .turn_inner(
                "Now list the files.",
                false,
                Some(&second_head),
                None,
                None,
                Some(note_for(&second_sentence, 1_200.0)),
                vec![text_reply("Here they are.").into()],
            )
            .await;
        let previous = one.last().unwrap();
        let current = &two[0];

        // The note is a section patch, which these wires fold into the system head: a changed
        // count costs one miss there, as v1's canvas counts do, and the telemetry names the note
        // as the only change.
        assert_eq!(
            transcript_difference_source(previous, current).as_deref(),
            Some("system:design-canvas-status"),
            "{label}: only the canvas note changed"
        );
        assert_eq!(current.wire[0], previous.wire[0], "{label}: the tool list is byte-identical");
        assert!(current.carries("design_system"), "{label}: the tool stays declared");
        assert!(
            current.carries("The app's DESIGN.md is its design system's source of truth"),
            "{label}: the flag-on section is in the prompt"
        );
        assert!(current.carries(&second_sentence), "{label}: the new counts reach the model");
        assert!(
            previous.carries(&first_sentence) && !previous.carries(&second_sentence),
            "{label}: turn 1 carries only its own counts"
        );

        // Unchanged counts: llm-client's note adds nothing over the journal, so the next turn
        // extends the last exactly.
        let third = design_turn();
        assert_eq!(third.status_sentence(), second_sentence, "{label}");
        let journaled = harness.session.build_context().await.unwrap().messages;
        let line = format!("1 page, 0 frames. {second_sentence}");
        let (checked, added) = with_canvas_status_note(&journaled, &line, 1_300.0);
        assert!(!added, "{label}: the journal already holds this note");
        assert_eq!(checked.len(), journaled.len());
        let third_head = head(&third);
        let three = harness.turn_with_assembly("And the styles?", &third_head, vec![text_reply("Here.").into()]).await;
        let before_third = &harness.requests[harness.requests.len() - 2];
        let unchanged = &three[0];
        assert_eq!(first_wire_mismatch(before_third, unchanged), None, "{label}: the prompt cache holds");
        assert_eq!(transcript_difference_source(before_third, unchanged), None, "{label}: the prompt cache holds");
    }
}
