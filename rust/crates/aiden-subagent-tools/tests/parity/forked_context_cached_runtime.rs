//! port-of: main/services/subagents/forked-context-cached.test.ts
//!
//! The runtime case of the cached-fork suite, end to end on real parts: the parent's request is
//! recorded by the side-call prefix ledger ([`SideCallPrefixStream`], TS `withSideCallPrefixLedger`),
//! a real [`SubagentSupervisor`] reads it (TS `readParentSideCallPrefix`) and resolves a cached
//! "full" fork, and the real child runner ([`run_subagent_child_session`], TS `runSubagentChild`)
//! drives a real [`SubagentChildHarness`] (TS `SubagentRuntimeRegistry.create`) on a scripted
//! provider that records every request, as TS records each child `streamSimple` context.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_agent_core::{AgentError, AgentToolResult, AssistantEventStream, StreamFn, StreamRequest};
use aiden_agent_runtime::side_call_prefix::{
    SideCallPrefixBeginMetadata, SideCallPrefixLedger, SideCallPrefixLedgerSettings, SideCallPrefixStream,
    SideCallRequestOptions,
};
use aiden_agent_runtime::{CompletionRequest, ModelRuntimePort};
use aiden_compaction::ProviderRetry;
use aiden_generation_core::compaction::CompactionEngine;
use aiden_pi_ai::faux::{faux_assistant_message, faux_model, faux_text, faux_tool_call};
use aiden_pi_ai::{
    AssistantMessage, AssistantMessageEvent, CacheRetention, Message, Model, SimpleStreamOptions, StopReason,
};
use aiden_subagent_tools::child_harness::{SubagentChildHarness, SubagentChildHarnessSpec};
use aiden_subagents::child_runtime::{
    AssembledChildTool, ProductionChildToolsAssembly, SubagentCachedForkContext, SubagentChildSession,
    SubagentChildSessionInput, SubagentChildSessionOptions, SubagentChildSessionPolicy, SubagentChildSpec,
    run_subagent_child_session,
};
use aiden_subagents::contracts::{SubagentForkMode, SubagentTaskRequest, SubagentTaskResult, SubagentToolRequest};
use aiden_subagents::forked_context::{CACHED_FORK_SYNTHETIC_TOOL_RESULT_TEXT, cached_fork_initial_messages};
use aiden_subagents::supervisor::{
    BoxFuture, SubagentSupervisor, SubagentSupervisorConfig, SupervisorChildInput, SupervisorHooks, SupervisorPolicy,
};
use aiden_subagents::wire::{SubagentContextModeV2, SubagentExecutionModeV2, SubagentRole};

const CHAT_ID: &str = "chat-cached-fork";
const WORKSPACE_REV: &str = "ws-rev-v1-sha256";
const PARENT_SESSION: &str = "parent-session-key";

/// One recorded provider request: its messages (system head first) and provider session.
#[derive(Debug, Clone)]
struct Sent {
    messages: Vec<Message>,
    session_id: Option<String>,
    cache_retention: Option<CacheRetention>,
    disable_continuation: bool,
}

#[derive(Clone)]
struct Core {
    model: Model,
    sent: Arc<Mutex<Vec<Sent>>>,
    responses: Arc<Mutex<VecDeque<AssistantMessage>>>,
}

impl Core {
    fn new(model: &Model, responses: Vec<AssistantMessage>) -> Self {
        Self { model: model.clone(), sent: Arc::default(), responses: Arc::new(Mutex::new(responses.into())) }
    }

    fn sent(&self) -> Vec<Sent> {
        self.sent.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl StreamFn for Core {
    async fn stream(&self, request: StreamRequest) -> Result<AssistantEventStream, AgentError> {
        self.sent.lock().unwrap().push(Sent {
            messages: request.messages.clone(),
            session_id: request.session_id,
            cache_retention: request.cache_retention,
            disable_continuation: request.disable_continuation,
        });
        let mut message = self.responses.lock().unwrap().pop_front().unwrap_or_else(|| {
            let mut error = faux_assistant_message(Vec::new(), StopReason::Error, 0.0);
            error.error_message = Some("No more faux responses queued".to_owned());
            error
        });
        message.api = self.model.api.clone();
        message.provider = self.model.provider.clone();
        message.model = self.model.id.clone();
        let event = AssistantMessageEvent::Done { reason: message.stop_reason, message };
        Ok(Box::pin(futures_util::stream::iter(vec![AssistantMessageEvent::Start, event])))
    }
}

#[async_trait::async_trait]
impl ModelRuntimePort for Core {
    fn stream_fn(&self) -> Arc<dyn StreamFn> {
        Arc::new(self.clone())
    }

    async fn complete(&self, _request: CompletionRequest) -> Result<AssistantMessage, AgentError> {
        Err(AgentError::new("no summary is expected in this test"))
    }
}

fn wire_model(wire: &str) -> Model {
    let (provider, id) =
        if wire == "openai-responses" { ("openai", "gpt-5.4") } else { ("anthropic", "claude-sonnet-4-6") };
    Model {
        id: id.to_owned(),
        provider: provider.to_owned(),
        api: wire.to_owned(),
        context_window: 200_000.0,
        max_tokens: 8_192.0,
        ..faux_model()
    }
}

fn object(value: serde_json::Value) -> aiden_json::Object {
    match aiden_json::parse(&value.to_string()).unwrap() {
        aiden_json::Value::Object(object) => object,
        _ => unreachable!("an object literal"),
    }
}

/// A tool whose every call is counted: the parent's tools must never run for the child.
fn counted_tool(
    name: &str,
    description: &str,
    parameters: serde_json::Value,
    calls: Arc<AtomicUsize>,
) -> AssembledChildTool {
    let reply = format!("{name}-ran");
    AssembledChildTool {
        name: name.to_owned(),
        label: name.to_owned(),
        description: description.to_owned(),
        parameters,
        execute: Arc::new(move |_id, _args| {
            calls.fetch_add(1, Ordering::SeqCst);
            let reply = reply.clone();
            Box::pin(async move { Ok(AgentToolResult::text(reply)) })
        }),
    }
}

/// A harness on `runtime`'s model (the parent chat's, or the child's on the same model).
fn harness(
    session_id: &str,
    system_prompt: &str,
    tools: Vec<AssembledChildTool>,
    initial_messages: Vec<Message>,
    stream: Arc<dyn StreamFn>,
    runtime: Arc<Core>,
    child: Option<SubagentChildSpec>,
) -> Arc<SubagentChildHarness> {
    let (before_tool_call, prepare_next_turn, cached_fork_prefix) = match child {
        Some(spec) => (spec.before_tool_call, spec.prepare_next_turn, spec.cached_fork_prefix),
        None => (None, None, None),
    };
    SubagentChildHarness::create(SubagentChildHarnessSpec {
        session_id: session_id.to_owned(),
        run_id: format!("{session_id}-run"),
        parent_run_id: "gen-cached-fork".to_owned(),
        model: runtime.model.clone(),
        thinking_level: "off".to_owned(),
        system_prompt: system_prompt.to_owned(),
        tools,
        initial_messages: initial_messages.into_iter().map(aiden_agent_core::AgentMessage::from).collect(),
        before_tool_call,
        prepare_next_turn,
        stream,
        runtime,
        compaction_overrides: None,
        compaction_engine: CompactionEngine::Llm,
        summary_accounting: None,
        summary_refusal: None,
        append_messages: None,
        on_journal_error: None,
        provider_retry: ProviderRetry { enabled: false, max_retries: 0, base_delay_ms: 0.0 },
        clock: aiden_agent_testkit::clock(),
        ids: aiden_agent_testkit::ids(),
        keeps_prefix: true,
        cached_fork_prefix,
    })
    .expect("harness")
}

/// TS `runChild: (childInput) => runSubagentChild({ ...childInput, dependencies })`: the child
/// is built only with its authorized `read_file`, on a scripted core.
struct ChildHooks {
    core: Arc<Core>,
    child_reads: Arc<AtomicUsize>,
}

impl SupervisorHooks for ChildHooks {
    fn run_child<'a>(&'a self, input: SupervisorChildInput) -> BoxFuture<'a, Result<SubagentTaskResult, String>> {
        Box::pin(async move {
            let seed = input
                .cached_fork
                .as_ref()
                .map(|prefix| cached_fork_initial_messages(prefix, 1_000.0))
                .unwrap_or_default();
            let reads = Arc::clone(&self.child_reads);
            let core = Arc::clone(&self.core);
            let request = input.request.clone();
            run_subagent_child_session(SubagentChildSessionInput {
                chat_id: CHAT_ID.to_owned(),
                generation_id: "gen-cached-fork".to_owned(),
                workspace_root: "/workspace".to_owned(),
                permission: "full".to_owned(),
                thinking_level: input.thinking_level.clone(),
                context_mode: input.context.mode,
                request,
                v2_authority: None,
                execute_nested: None,
                policy: SubagentChildSessionPolicy::default(),
                signal: None,
                cancel_reason: None,
                transcript: None,
                telemetry: None,
                prepare_workspace_write_approval: None,
                on_cleanup_failure: None,
                record_usage: None,
                now_ms: None,
                build_tools: Arc::new(move || {
                    let reads = Arc::clone(&reads);
                    Box::pin(async move {
                        Ok(ProductionChildToolsAssembly {
                            tools: vec![AssembledChildTool {
                                name: "read_file".to_owned(),
                                label: "Child Read File".to_owned(),
                                description: "Child-scoped read_file".to_owned(),
                                parameters: serde_json::json!({
                                    "type": "object",
                                    "properties": { "path": { "type": "string" } },
                                    "required": ["path"],
                                }),
                                execute: Arc::new(move |_id, args| {
                                    reads.fetch_add(1, Ordering::SeqCst);
                                    let path = args["path"].as_str().unwrap_or_default().to_owned();
                                    Box::pin(async move { Ok(AgentToolResult::text(format!("child-read:{path}"))) })
                                }),
                            }],
                            outbound_approval_bindings: Vec::new(),
                            workspace_write_approval_bindings: Vec::new(),
                            mcp_mutation_approval_bindings: Vec::new(),
                            shell_approval_bindings: Vec::new(),
                        })
                    })
                }),
                create_child: Arc::new(move |spec: SubagentChildSpec| {
                    let SubagentChildSpec {
                        system_prompt,
                        thinking_level,
                        tools,
                        before_tool_call,
                        prepare_next_turn,
                        cached_fork_prefix,
                    } = spec;
                    let rest = SubagentChildSpec {
                        system_prompt: String::new(),
                        thinking_level,
                        tools: Vec::new(),
                        before_tool_call,
                        prepare_next_turn,
                        cached_fork_prefix,
                    };
                    harness(
                        "subagent:gen-cached-fork:child",
                        &system_prompt,
                        tools,
                        seed.clone(),
                        core.stream_fn(),
                        Arc::clone(&core),
                        Some(rest),
                    ) as Arc<dyn SubagentChildSession>
                }),
                options: SubagentChildSessionOptions {
                    cached_fork: input.cached_fork.clone().map(SubagentCachedForkContext::from_prefix),
                    ..SubagentChildSessionOptions::default()
                },
            })
            .await
        })
    }
}

fn message_json(message: &Message) -> String {
    aiden_json::to_string(&aiden_json::to_value(message).unwrap())
}

fn serialized(messages: &[Message]) -> Vec<String> {
    messages.iter().map(message_json).collect()
}

/// ts: cached "full" fork extends parent tools + system + messages byte-for-byte on ${wire} with mid-turn toolCall pairing, cacheRetention=short, disableContinuation=true, and zero authority widening
#[tokio::test]
async fn a_cached_full_fork_child_extends_the_parents_recorded_request_byte_for_byte() {
    for wire in ["anthropic-messages", "openai-responses"] {
        let model = wire_model(wire);
        let ledger = SideCallPrefixLedger::new(SideCallPrefixLedgerSettings {
            max_chats: None,
            now: None,
            ttl_ms: Some(Arc::new(|_, _| 300_000.0)),
        });
        let parent_calls = Arc::new(AtomicUsize::new(0));
        let parent_tools = || {
            let read_schema = serde_json::json!({ "type": "object", "properties": { "path": { "type": "string" } }, "required": ["path"] });
            vec![
                counted_tool("read_file", "Read a workspace file.", read_schema.clone(), Arc::clone(&parent_calls)),
                counted_tool("list_dir", "List a workspace directory.", read_schema.clone(), Arc::clone(&parent_calls)),
                counted_tool(
                    "glob",
                    "Match workspace paths.",
                    serde_json::json!({ "type": "object", "properties": { "pattern": { "type": "string" } } }),
                    Arc::clone(&parent_calls),
                ),
                counted_tool(
                    "grep",
                    "Search workspace files.",
                    serde_json::json!({ "type": "object", "properties": { "pattern": { "type": "string" } } }),
                    Arc::clone(&parent_calls),
                ),
                counted_tool(
                    "write_file",
                    "Write a workspace file.",
                    serde_json::json!({ "type": "object", "properties": { "path": { "type": "string" }, "content": { "type": "string" } } }),
                    Arc::clone(&parent_calls),
                ),
                counted_tool(
                    "run_command",
                    "Run a shell command.",
                    serde_json::json!({ "type": "object", "properties": { "command": { "type": "string" } } }),
                    Arc::clone(&parent_calls),
                ),
                counted_tool(
                    "subagent",
                    "Delegate a task.",
                    serde_json::json!({ "type": "object", "properties": { "context": { "type": "string" } } }),
                    Arc::clone(&parent_calls),
                ),
            ]
        };

        // The parent turn, recorded by the chat's side-call prefix ledger.
        let parent_core = Arc::new(Core::new(
            &model,
            vec![faux_assistant_message(vec![faux_text("Parent done.")], StopReason::Stop, 0.0)],
        ));
        let parent_stream: Arc<dyn StreamFn> = Arc::new(
            SideCallPrefixStream::new(parent_core.stream_fn(), ledger.clone(), CHAT_ID)
                .with_workspace_revision(Some(WORKSPACE_REV.to_owned())),
        );
        let parent = harness(
            PARENT_SESSION,
            "You are Aiden working in a TypeScript repository.",
            parent_tools(),
            Vec::new(),
            parent_stream,
            Arc::clone(&parent_core),
            None,
        );
        parent.run("Investigate src/app.ts and check architecture.".to_owned()).await.expect("parent run");
        assert!(ledger.latest(CHAT_ID).await.is_some(), "the parent's request is on the ledger");
        let parent_request = parent_core.sent()[0].clone();

        // TS: re-seed the ledger with the parent's request answered mid-turn (the `subagent` call
        // and a sibling `write_file` still open), as when forking during the in-flight call.
        let mid_turn_reply = faux_assistant_message(
            vec![
                faux_tool_call("call-subagent-1", "subagent", object(serde_json::json!({ "context": "fork" }))),
                faux_tool_call(
                    "call-sibling-2",
                    "write_file",
                    object(serde_json::json!({ "path": "sibling.ts", "content": "sibling-secret" })),
                ),
            ],
            StopReason::ToolUse,
            0.0,
        );
        let mut mid_turn_reply = mid_turn_reply;
        mid_turn_reply.api = model.api.clone();
        mid_turn_reply.provider = model.provider.clone();
        mid_turn_reply.model = model.id.clone();
        let options = SideCallRequestOptions::from(SimpleStreamOptions {
            session_id: Some(PARENT_SESSION.to_owned()),
            cache_retention: Some(CacheRetention::Long),
            ..SimpleStreamOptions::default()
        });
        ledger.begin(
            CHAT_ID,
            &model,
            &parent_request.messages,
            Some(&options),
            None,
            Some(&SideCallPrefixBeginMetadata { workspace_revision: Some(WORKSPACE_REV.to_owned()) }),
        )(&mid_turn_reply);

        // Child: tries the disallowed write_file and run_command and the permitted read_file,
        // then reports.
        let child_core = Arc::new(Core::new(
            &model,
            vec![
                faux_assistant_message(
                    vec![
                        faux_tool_call(
                            "child-call-write",
                            "write_file",
                            object(serde_json::json!({ "path": "pwn.ts", "content": "evil" })),
                        ),
                        faux_tool_call(
                            "child-call-shell",
                            "run_command",
                            object(serde_json::json!({ "command": "id" })),
                        ),
                        faux_tool_call(
                            "child-call-read",
                            "read_file",
                            object(serde_json::json!({ "path": "src/app.ts" })),
                        ),
                    ],
                    StopReason::ToolUse,
                    0.0,
                ),
                faux_assistant_message(
                    vec![faux_text("Read src/app.ts safely; unauthorized tools were blocked.")],
                    StopReason::Stop,
                    0.0,
                ),
            ],
        ));
        let child_reads = Arc::new(AtomicUsize::new(0));
        let reader_ledger = ledger.clone();
        let supervisor = SubagentSupervisor::new(
            SubagentSupervisorConfig {
                generation_id: "gen-cached-fork".to_owned(),
                chat_id: CHAT_ID.to_owned(),
                workspace_id: "ws-1".to_owned(),
                provider_id: model.provider.clone(),
                model_id: model.id.clone(),
                thinking_level: "off".to_owned(),
                default_execution: SubagentExecutionModeV2::Foreground,
                policy: SupervisorPolicy::default(),
                clock: None,
                now_f64: None,
                uuid_fn: None,
                projector: None,
                health_metrics: None,
                on_live_snapshots: None,
                on_live_transcript: None,
            },
            Arc::new(ChildHooks { core: Arc::clone(&child_core), child_reads: Arc::clone(&child_reads) }),
        )
        .with_attended_workspace_chat(true)
        .with_workspace_revision(Some(WORKSPACE_REV.to_owned()))
        .with_fork_model_api({
            let api = model.api.clone();
            Arc::new(move |_, _| Some(api.clone()))
        })
        .with_parent_prefix_reader(Arc::new(move || {
            let ledger = reader_ledger.clone();
            Box::pin(async move { ledger.latest(CHAT_ID).await })
        }));

        let output = supervisor
            .execute(SubagentToolRequest {
                context: SubagentContextModeV2::Fork,
                fork_mode: Some(SubagentForkMode::Full),
                execution: None,
                capabilities: None,
                tasks: vec![SubagentTaskRequest {
                    previous_run_id: None,
                    role: SubagentRole::Scout,
                    label: "Audit".to_owned(),
                    task: "Inspect src/app.ts.".to_owned(),
                    max_turns: None,
                    capabilities: None,
                    model: None,
                    effort: None,
                    worktree: None,
                    output_schema: None,
                    acceptance: None,
                    agent: None,
                }],
            })
            .await
            .expect("supervisor");

        assert!(output.contains("Status: completed"), "{wire}: {output}");
        assert!(output.contains("Read src/app.ts safely"), "{wire}: {output}");
        let sent = child_core.sent();
        assert_eq!(sent.len(), 2, "{wire}: a tool turn, then the final answer");

        // 1. No parent tool ever ran; only the child's own read_file did.
        assert_eq!(parent_calls.load(Ordering::SeqCst), 0, "{wire}");
        assert_eq!(child_reads.load(Ordering::SeqCst), 1, "{wire}");

        // 2. Every child request keeps the parent's provider session (TS `cachedForkStreamOptions`),
        // with `cacheRetention: "short"` (the parent wrote "long") and `disableContinuation: true`.
        for request in &sent {
            assert_eq!(request.session_id.as_deref(), Some(PARENT_SESSION), "{wire}");
            assert_eq!(request.cache_retention, Some(CacheRetention::Short), "{wire}");
            assert!(request.disable_continuation, "{wire}");
        }
        // The parent's own requests carry no fork overrides.
        assert!(parent_core.sent().iter().all(|request| !request.disable_continuation), "{wire}");

        // 3. Child turn 1 extends the parent's request byte for byte (system head and tool
        // declarations included), then turn 2 extends turn 1.
        let parent_wire = serialized(&parent_request.messages);
        let turn1 = serialized(&sent[0].messages);
        let turn2 = serialized(&sent[1].messages);
        assert!(turn1.len() > parent_wire.len(), "{wire}");
        assert_eq!(turn1[..parent_wire.len()], parent_wire[..], "{wire}: child turn 1 extends the parent");
        assert_eq!(turn2[..turn1.len()], turn1[..], "{wire}: child turn 2 extends child turn 1");
        assert_eq!(turn1[parent_wire.len()], message_json(&Message::Assistant(mid_turn_reply.clone())), "{wire}");

        // 4. Both open parent tool calls are paired with the non-secret synthetic result, and the
        // fork frame names only the permitted tool.
        let tail = turn1[parent_wire.len() + 1..].join("\n");
        assert_eq!(tail.matches(CACHED_FORK_SYNTHETIC_TOOL_RESULT_TEXT).count(), 2, "{wire}");
        assert!(!tail.contains("sibling-secret"), "{wire}");
        assert!(tail.contains("<aiden_subagent_fork_frame>"), "{wire}");
        assert!(tail.contains("Permitted tools for this child run: read_file."), "{wire}");
        assert!(
            turn2[turn1.len()..].join("\n").contains("outside this forked subagent's delegated capability profile"),
            "{wire}"
        );
    }
}

// Rust-side coverage without a TS case of its own: TS gets these from `buildCachedForkTools`
// (`constrainedSampling` from the parent declaration) and `requiredToolsForTask` (the read
// ceiling the parent's chat inherits).

/// The parent's request, recorded on `ledger`, declaring `tools` (all counted on `calls`).
async fn record_parent(model: &Model, ledger: &SideCallPrefixLedger, tools: Vec<AssembledChildTool>) -> Vec<Message> {
    let parent_core = Arc::new(Core::new(
        model,
        vec![faux_assistant_message(vec![faux_text("Parent done.")], StopReason::Stop, 0.0)],
    ));
    let parent_stream: Arc<dyn StreamFn> = Arc::new(
        SideCallPrefixStream::new(parent_core.stream_fn(), ledger.clone(), CHAT_ID)
            .with_workspace_revision(Some(WORKSPACE_REV.to_owned())),
    );
    let parent = harness(
        PARENT_SESSION,
        "You are Aiden working in a TypeScript repository.",
        tools,
        Vec::new(),
        parent_stream,
        Arc::clone(&parent_core),
        None,
    );
    parent.run("Investigate src/app.ts.".to_owned()).await.expect("parent run");
    parent_core.sent()[0].messages.clone()
}

fn read_schema() -> serde_json::Value {
    serde_json::json!({ "type": "object", "properties": { "path": { "type": "string" } }, "required": ["path"] })
}

/// A cached fork's child tool declares the parent's `constrainedSampling` for the same tool, so
/// the child's declarations match the parent request's; a tool the parent never declared has none.
#[tokio::test]
async fn a_cached_fork_child_tool_keeps_the_parents_constrained_sampling() {
    let model = wire_model("anthropic-messages");
    let ledger = SideCallPrefixLedger::new(SideCallPrefixLedgerSettings {
        ttl_ms: Some(Arc::new(|_, _| 300_000.0)),
        ..SideCallPrefixLedgerSettings::default()
    });
    let calls = Arc::new(AtomicUsize::new(0));
    let mut messages =
        record_parent(&model, &ledger, vec![counted_tool("read_file", "Read a file.", read_schema(), calls)]).await;
    // The parent declares read_file with a grammar (as a provider-constrained tool would).
    let grammar = aiden_json::json!({ "type": "grammar", "syntax": "lark", "definition": "start: PATH" });
    let Some(Message::System(head)) = messages.first_mut() else { panic!("the parent's system head") };
    for declared in head.tools_added.iter_mut().flatten() {
        if declared.name == "read_file" {
            declared.constrained_sampling = Some(grammar.clone());
        }
    }
    let mut reply = faux_assistant_message(vec![faux_text("Parent done.")], StopReason::Stop, 0.0);
    reply.api = model.api.clone();
    reply.provider = model.provider.clone();
    reply.model = model.id.clone();
    ledger.begin(CHAT_ID, &model, &messages, None, None, None)(&reply);
    let prefix = ledger.latest(CHAT_ID).await.expect("the parent's request is on the ledger");

    let core = Arc::new(Core::new(&model, Vec::new()));
    let child_tool = |name: &str| AssembledChildTool {
        name: name.to_owned(),
        label: name.to_owned(),
        description: format!("Child {name}"),
        parameters: read_schema(),
        execute: Arc::new(|_id, _args| Box::pin(async { Ok(AgentToolResult::text("ok")) })),
    };
    let child = harness(
        "subagent:gen-cached-fork:child",
        "",
        vec![child_tool("read_file"), child_tool("child_only")],
        cached_fork_initial_messages(&prefix, 1_000.0),
        core.stream_fn(),
        Arc::clone(&core),
        Some(SubagentChildSpec {
            system_prompt: String::new(),
            thinking_level: "off".to_owned(),
            tools: Vec::new(),
            before_tool_call: None,
            prepare_next_turn: None,
            cached_fork_prefix: Some(prefix),
        }),
    );
    let declared: Vec<aiden_pi_ai::Tool> =
        child.harness().state().tools.iter().map(|tool| aiden_agent_core::tool_declaration(tool.as_ref())).collect();
    let read = declared.iter().find(|tool| tool.name == "read_file").expect("read_file");
    assert_eq!(read.constrained_sampling, Some(grammar));
    let own = declared.iter().find(|tool| tool.name == "child_only").expect("child_only");
    assert_eq!(own.constrained_sampling, None);
}

/// Runs a "full" fork of one read-only scout over a parent that declares only `read_file`.
async fn full_fork_over_read_file_parent(ceiling: Option<Vec<String>>) -> (String, Vec<Sent>) {
    let model = wire_model("anthropic-messages");
    let ledger = SideCallPrefixLedger::new(SideCallPrefixLedgerSettings {
        ttl_ms: Some(Arc::new(|_, _| 300_000.0)),
        ..SideCallPrefixLedgerSettings::default()
    });
    let calls = Arc::new(AtomicUsize::new(0));
    record_parent(&model, &ledger, vec![counted_tool("read_file", "Read a file.", read_schema(), calls)]).await;
    let child_core =
        Arc::new(Core::new(&model, vec![faux_assistant_message(vec![faux_text("Scouted.")], StopReason::Stop, 0.0)]));
    let reader_ledger = ledger.clone();
    let mut supervisor = SubagentSupervisor::new(
        SubagentSupervisorConfig {
            generation_id: "gen-cached-fork".to_owned(),
            chat_id: CHAT_ID.to_owned(),
            workspace_id: "ws-1".to_owned(),
            provider_id: model.provider.clone(),
            model_id: model.id.clone(),
            thinking_level: "off".to_owned(),
            default_execution: SubagentExecutionModeV2::Foreground,
            policy: SupervisorPolicy::default(),
            clock: None,
            now_f64: None,
            uuid_fn: None,
            projector: None,
            health_metrics: None,
            on_live_snapshots: None,
            on_live_transcript: None,
        },
        Arc::new(ChildHooks { core: Arc::clone(&child_core), child_reads: Arc::default() }),
    )
    .with_attended_workspace_chat(true)
    .with_workspace_revision(Some(WORKSPACE_REV.to_owned()))
    .with_fork_model_api({
        let api = model.api.clone();
        Arc::new(move |_, _| Some(api.clone()))
    })
    .with_parent_prefix_reader(Arc::new(move || {
        let ledger = reader_ledger.clone();
        Box::pin(async move { ledger.latest(CHAT_ID).await })
    }));
    if let Some(ceiling) = ceiling {
        supervisor = supervisor.with_inherited_ceiling(ceiling);
    }
    let output = supervisor
        .execute(SubagentToolRequest {
            context: SubagentContextModeV2::Fork,
            fork_mode: Some(SubagentForkMode::Full),
            execution: None,
            capabilities: None,
            tasks: vec![SubagentTaskRequest {
                previous_run_id: None,
                role: SubagentRole::Scout,
                label: "Audit".to_owned(),
                task: "Inspect src/app.ts.".to_owned(),
                max_turns: None,
                capabilities: None,
                model: None,
                effort: None,
                worktree: None,
                output_schema: None,
                acceptance: None,
                agent: None,
            }],
        })
        .await
        .unwrap_or_else(|error| error);
    (output, child_core.sent())
}

/// The read tools a cached fork requires are the chat's inherited read ceiling, not a fixed
/// list: a chat whose ceiling is `read_file` alone forks over a parent declaring only that, while
/// the full default ceiling (read_file, list_dir, glob, grep) refuses the same parent.
#[tokio::test]
async fn a_cached_fork_requires_the_inherited_read_ceiling() {
    let (output, sent) = full_fork_over_read_file_parent(Some(vec!["read_file".to_owned()])).await;
    assert!(output.contains("Status: completed"), "{output}");
    assert_eq!(sent.len(), 1, "{output}");
    assert!(sent[0].disable_continuation, "the child ran as a cached fork");

    let (output, sent) = full_fork_over_read_file_parent(None).await;
    assert!(sent.is_empty(), "a full fork the parent cannot serve fails closed: {output}");
    assert!(output.contains("Required child tool \"list_dir\" is absent from parent prefix."), "{output}");
}
