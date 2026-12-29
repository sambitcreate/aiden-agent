//! port-of: main/services/subagents/subagent-child-runtime.test.ts

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_agent_core::AgentToolResult;
use aiden_core::FakeClock;
use aiden_subagents::authority_v2::{
    CreateSubagentAuthorityV2Input, SubagentAuthorityV2, SubagentBudgetV2, SubagentCapabilitySetV2,
    SubagentMcpDestructiveProfileV2, SubagentMcpIdempotencyProfileV2, SubagentMcpMutationClassificationV2,
    SubagentMcpMutationEffectProfileV2, SubagentMcpOpenWorldProfileV2, SubagentMcpScopeV2, SubagentMcpTaskSupportV2,
    SubagentMcpToolScopeV2, create_subagent_authority_v2, subagent_mcp_effect_profile_fingerprint_v2,
};
use aiden_subagents::child_runtime::{
    BuildProductionChildToolsInput, ChildMcpToolDeclaration, ProductionChildToolExecutors,
    ProductionChildToolsAssembly, SubagentChildEventListener, SubagentChildMessage, SubagentChildSession,
    SubagentChildSessionInput, SubagentChildSessionOptions, SubagentChildSessionPolicy, SubagentChildSpec,
    build_production_subagent_child_tools, run_subagent_child_session,
};
use aiden_subagents::contracts::SubagentTaskRequest;
use aiden_subagents::network_budget_v2::SubagentNetworkBudgetV2;
use aiden_subagents::wire::{SubagentContextModeV2, SubagentExecutionModeV2, SubagentRole};
use serde_json::json;
use tokio::sync::Mutex;

fn result_text(res: &AgentToolResult) -> String {
    res.content
        .iter()
        .filter_map(|p| match p {
            aiden_pi_ai::types::Content::Text(t) => Some(t.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn mcp_read_tool() -> SubagentMcpToolScopeV2 {
    SubagentMcpToolScopeV2::Read { tool_name: "lookup".to_owned(), schema_hash: "a".repeat(64) }
}

fn mcp_mut_tool() -> SubagentMcpToolScopeV2 {
    let classification = SubagentMcpMutationClassificationV2::DeclaredMutating;
    let destructive = SubagentMcpDestructiveProfileV2::Destructive;
    let idempotency = SubagentMcpIdempotencyProfileV2::NotDeclared;
    let open_world = SubagentMcpOpenWorldProfileV2::Open;
    let task_support = SubagentMcpTaskSupportV2::Forbidden;
    let fingerprint =
        subagent_mcp_effect_profile_fingerprint_v2(classification, destructive, idempotency, open_world, task_support);
    SubagentMcpToolScopeV2::Mutating {
        tool_name: "publish".to_owned(),
        schema_hash: "b".repeat(64),
        effect_profile: SubagentMcpMutationEffectProfileV2 {
            classification,
            destructive,
            idempotency,
            open_world,
            task_support,
            fingerprint,
        },
    }
}

/// What the "docs" server publishes for [`mcp_read_tool`] and [`mcp_mut_tool`].
fn docs_tools() -> Vec<ChildMcpToolDeclaration> {
    ["lookup", "publish"]
        .map(|tool| ChildMcpToolDeclaration {
            server_id: "docs".to_owned(),
            tool_name: tool.to_owned(),
            name: format!("docs__{tool}"),
            description: format!("{tool}, as declared"),
            parameters: json!({ "type": "object", "properties": { "query": { "type": "string" } } }),
        })
        .into()
}

fn make_authority(caps: SubagentCapabilitySetV2, max_net: u32, expires_at: i64) -> SubagentAuthorityV2 {
    create_subagent_authority_v2(CreateSubagentAuthorityV2Input {
        grant_id: "grant-assembly".to_owned(),
        tree_root_id: "tree-assembly".to_owned(),
        run_id: "run-assembly".to_owned(),
        parent_run_id: None,
        depth: 1,
        authority_revision: 1,
        generation_id: "generation-assembly".to_owned(),
        chat_id: "chat-assembly".to_owned(),
        workspace_id: "workspace-assembly".to_owned(),
        workspace_revision: "workspace-revision".to_owned(),
        owner_document_id: "document-assembly".to_owned(),
        provider_fingerprint: "provider-assembly".to_owned(),
        model_fingerprint: "model-assembly".to_owned(),
        context_revision: "context-assembly".to_owned(),
        execution: SubagentExecutionModeV2::Foreground,
        context: SubagentContextModeV2::Fresh,
        thinking_level: "medium".to_owned(),
        capabilities: caps,
        budgets: SubagentBudgetV2 {
            deadline_ms: 60_000,
            max_turns: 4,
            max_tool_calls: 4,
            max_output_chars: 4_000,
            max_tokens: 4_000,
            max_launches: 1,
            max_depth: 1,
            max_active: 1,
            max_queued: 1,
            max_network_operations: max_net,
        },
        expires_at,
    })
    .expect("authority")
}

/// ts: production child assembly executes web and enforces one mixed web/MCP ceiling
#[tokio::test]
async fn production_child_assembly_executes_web_and_enforces_one_mixed_web_mcp_ceiling() {
    let auth = make_authority(
        SubagentCapabilitySetV2 {
            workspace_read: false,
            workspace_write: false,
            shell: false,
            web: true,
            delegation: false,
            mcp: vec![SubagentMcpScopeV2 {
                server_id: "docs".to_owned(),
                connection_fingerprint: "d".repeat(64),
                tools: vec![mcp_read_tool()],
            }],
        },
        1,
        1_500,
    );
    let clock = Arc::new(FakeClock::new(1_000));
    let budget = Arc::new(Mutex::new(SubagentNetworkBudgetV2::new()));
    let web_calls = Arc::new(AtomicUsize::new(0));
    let mcp_calls = Arc::new(AtomicUsize::new(0));
    let wc = Arc::clone(&web_calls);
    let mc = Arc::clone(&mcp_calls);
    let assembly = build_production_subagent_child_tools(BuildProductionChildToolsInput {
        authority: Some(auth),
        mcp_tools: docs_tools(),
        network_budget: Some(budget),
        clock: Some(clock),
        executors: ProductionChildToolExecutors {
            web_search: Some(Arc::new(move |_call_id, args| {
                let wc = Arc::clone(&wc);
                Box::pin(async move {
                    wc.fetch_add(1, Ordering::AcqRel);
                    let q = args.get("query").and_then(serde_json::Value::as_str).unwrap_or("");
                    Ok(AgentToolResult::text(format!("results for {q}")))
                })
            })),
            mcp_tool: Some(Arc::new(move |_srv, name, _call_id, _args| {
                let mc = Arc::clone(&mc);
                Box::pin(async move {
                    mc.fetch_add(1, Ordering::AcqRel);
                    Ok(AgentToolResult::text(format!("mcp:{name}")))
                })
            })),
            ..Default::default()
        },
        ..Default::default()
    })
    .unwrap();

    let mut kinds: Vec<&str> = assembly.outbound_approval_bindings.iter().map(|b| b.kind.as_str()).collect();
    kinds.sort();
    assert_eq!(kinds, vec!["mcp", "web"]);
    assert!(assembly.workspace_write_approval_bindings.is_empty());

    let web = assembly.tools.iter().find(|t| t.name == "web_search").unwrap();
    let mcp = assembly.tools.iter().find(|t| t.name != "web_search").unwrap();
    let res = web.invoke("web-1", json!({ "query": "docs" })).await.unwrap();
    assert_eq!(result_text(&res), "results for docs");
    assert_eq!(web_calls.load(Ordering::Acquire), 1);

    // Budget of 1 exhausted across web+MCP -> MCP call rejected without invoking MCP backend.
    let err = mcp.invoke("mcp-1", json!({ "query": "one" })).await.unwrap_err();
    assert!(err.contains("network budget exhausted"), "got: {err}");
    assert_eq!(mcp_calls.load(Ordering::Acquire), 0);
}

/// rust-only: executors that spend the run's budget as a request goes out
/// (`consumeNetworkOperation`, subagent-mcp-mutation.ts:767-779) are asked for every call, also
/// after the assembly's own count would have refused; a call the person denied costs nothing.
#[tokio::test]
async fn executors_that_spend_the_budget_themselves_decide_which_call_counts() {
    let auth = make_authority(
        SubagentCapabilitySetV2 {
            workspace_read: false,
            workspace_write: false,
            shell: false,
            web: true,
            delegation: false,
            mcp: Vec::new(),
        },
        1,
        1_500,
    );
    let assembly = build_production_subagent_child_tools(BuildProductionChildToolsInput {
        authority: Some(auth),
        executors_spend_network: true,
        clock: Some(Arc::new(FakeClock::new(1_000))),
        executors: ProductionChildToolExecutors {
            web_search: Some(Arc::new(|_call_id, args| {
                Box::pin(async move {
                    if args.get("query").and_then(serde_json::Value::as_str) == Some("denied") {
                        return Err("The person denied it.".to_owned());
                    }
                    Ok(AgentToolResult::text("results"))
                })
            })),
            ..Default::default()
        },
        ..Default::default()
    })
    .unwrap();
    let web = assembly.tools.iter().find(|t| t.name == "web_search").unwrap();
    let denied = web.invoke("web-1", json!({ "query": "denied" })).await.unwrap_err();
    assert_eq!(denied, "The person denied it.");
    assert_eq!(result_text(&web.invoke("web-2", json!({ "query": "docs" })).await.unwrap()), "results");
}

/// ts: MCP execution requires exact true budget consent and rechecks slow expiry first
#[tokio::test]
async fn mcp_execution_requires_exact_true_budget_consent_and_rechecks_slow_expiry_first() {
    // TS `consumeNetworkOperation: () => false`: the budget refuses, the call rejects with a
    // budget failure, consent was asked exactly once, and the MCP server is never called.
    let refusing_auth = make_authority(
        SubagentCapabilitySetV2 {
            web: false,
            mcp: vec![SubagentMcpScopeV2 {
                server_id: "docs".to_owned(),
                connection_fingerprint: "d".repeat(64),
                tools: vec![mcp_read_tool()],
            }],
            ..Default::default()
        },
        1,
        5_000,
    );
    let refusing_budget = Arc::new(Mutex::new(SubagentNetworkBudgetV2::new()));
    assert_eq!(refusing_budget.lock().await.consume(&refusing_auth), Ok(true));
    let refused_calls = Arc::new(AtomicUsize::new(0));
    let rc = Arc::clone(&refused_calls);
    let refusing = build_production_subagent_child_tools(BuildProductionChildToolsInput {
        authority: Some(refusing_auth.clone()),
        mcp_tools: docs_tools(),
        network_budget: Some(refusing_budget.clone()),
        clock: Some(Arc::new(FakeClock::new(1_000))),
        executors: ProductionChildToolExecutors {
            mcp_tool: Some(Arc::new(move |_, _, _, _| {
                let rc = Arc::clone(&rc);
                Box::pin(async move {
                    rc.fetch_add(1, Ordering::AcqRel);
                    Ok(AgentToolResult::text("should not run"))
                })
            })),
            ..Default::default()
        },
        ..Default::default()
    })
    .unwrap();
    let binding = refusing.outbound_approval_bindings.iter().find(|b| b.kind == "mcp").expect("mcp binding");
    let refused_tool = refusing.tools.iter().find(|t| t.name == binding.tool_name).expect("mcp tool");
    let refused = refused_tool.invoke("mcp-false", json!({ "query": "one" })).await.unwrap_err();
    assert!(refused.contains("failed") || refused.contains("budget"), "got: {refused}");
    assert_eq!(refusing_budget.lock().await.used(&refusing_auth), 1);
    assert_eq!(refused_calls.load(Ordering::Acquire), 0);

    let auth = make_authority(
        SubagentCapabilitySetV2 {
            web: false,
            mcp: vec![SubagentMcpScopeV2 {
                server_id: "docs".to_owned(),
                connection_fingerprint: "d".repeat(64),
                tools: vec![mcp_read_tool()],
            }],
            ..Default::default()
        },
        1,
        1_500,
    );
    let clock = Arc::new(FakeClock::new(1_500));
    let budget = Arc::new(Mutex::new(SubagentNetworkBudgetV2::new()));
    let mcp_calls = Arc::new(AtomicUsize::new(0));
    let mc = Arc::clone(&mcp_calls);
    let exp_assembly = build_production_subagent_child_tools(BuildProductionChildToolsInput {
        authority: Some(auth.clone()),
        mcp_tools: docs_tools(),
        network_budget: Some(budget.clone()),
        clock: Some(clock),
        executors: ProductionChildToolExecutors {
            mcp_tool: Some(Arc::new(move |_, _, _, _| {
                let mc = Arc::clone(&mc);
                Box::pin(async move {
                    mc.fetch_add(1, Ordering::AcqRel);
                    Ok(AgentToolResult::text("should not run"))
                })
            })),
            ..Default::default()
        },
        ..Default::default()
    })
    .unwrap();
    let mcp = exp_assembly.tools.iter().find(|t| t.name == "docs__lookup").unwrap();
    let err = mcp.invoke("mcp-exp", json!({})).await.unwrap_err();
    assert!(err.contains("expired") || err.contains("revoked"));
    assert_eq!(budget.lock().await.used(&auth), 0);
    assert_eq!(mcp_calls.load(Ordering::Acquire), 0);

    // Without a real MCP executor, execution fails closed (never fabricates "evidence").
    let live_clock = Arc::new(FakeClock::new(1_000));
    let no_exec = build_production_subagent_child_tools(BuildProductionChildToolsInput {
        authority: Some(auth),
        mcp_tools: docs_tools(),
        clock: Some(live_clock),
        ..Default::default()
    })
    .unwrap();
    let err_no_exec = no_exec.tools[0].invoke("mcp-none", json!({})).await.unwrap_err();
    assert!(err_no_exec.contains("unavailable"), "expected fail-closed error, got: {err_no_exec}");
}

/// ts: production child assembly withholds ambient and privileged tools without exact V2 authority
#[test]
fn production_child_assembly_withholds_ambient_and_privileged_tools_without_exact_v2_authority() {
    let assembly = build_production_subagent_child_tools(BuildProductionChildToolsInput {
        authority: None,
        mcp_mutations_enabled: true,
        shell_enabled: true,
        ..Default::default()
    })
    .unwrap();
    assert!(assembly.tools.is_empty());
    assert!(assembly.outbound_approval_bindings.is_empty());
    assert!(assembly.workspace_write_approval_bindings.is_empty());
    assert!(assembly.mcp_mutation_approval_bindings.is_empty());
    assert!(assembly.shell_approval_bindings.is_empty());
}

/// ts: production assembly separates read-only, mutation-only, and mixed MCP tools
#[test]
fn production_assembly_separates_read_only_mutation_only_and_mixed_mcp_tools() {
    let auth_read = make_authority(
        SubagentCapabilitySetV2 {
            mcp: vec![SubagentMcpScopeV2 {
                server_id: "docs".to_owned(),
                connection_fingerprint: "d".repeat(64),
                tools: vec![mcp_read_tool()],
            }],
            ..Default::default()
        },
        2,
        60_000,
    );
    let read_only = build_production_subagent_child_tools(BuildProductionChildToolsInput {
        authority: Some(auth_read),
        mcp_tools: docs_tools(),
        ..Default::default()
    })
    .unwrap();
    assert_eq!(read_only.outbound_approval_bindings.len(), 1);
    assert!(read_only.mcp_mutation_approval_bindings.is_empty());

    let auth_mixed = make_authority(
        SubagentCapabilitySetV2 {
            mcp: vec![SubagentMcpScopeV2 {
                server_id: "docs".to_owned(),
                connection_fingerprint: "d".repeat(64),
                tools: vec![mcp_read_tool(), mcp_mut_tool()],
            }],
            ..Default::default()
        },
        2,
        60_000,
    );
    assert!(
        build_production_subagent_child_tools(BuildProductionChildToolsInput {
            authority: Some(auth_mixed.clone()),
            mcp_tools: docs_tools(),
            mcp_mutations_enabled: false,
            ..Default::default()
        })
        .is_err()
    );
    let mixed = build_production_subagent_child_tools(BuildProductionChildToolsInput {
        authority: Some(auth_mixed.clone()),
        mcp_tools: docs_tools(),
        mcp_mutations_enabled: true,
        ..Default::default()
    })
    .unwrap();
    assert_eq!(mixed.outbound_approval_bindings.len(), 1);
    assert_eq!(mixed.mcp_mutation_approval_bindings.len(), 1);
    // Each tool carries what its server publishes, and its approval is asked for under the same name.
    for (tool, declared) in mixed.tools.iter().zip(docs_tools()) {
        assert_eq!((&tool.name, &tool.description), (&declared.name, &declared.description));
        assert_eq!(tool.parameters, declared.parameters);
    }
    assert_eq!(mixed.tools.len(), 2);
    assert_eq!(mixed.outbound_approval_bindings[0].tool_name, "docs__lookup");
    assert_eq!(mixed.mcp_mutation_approval_bindings[0].child_agent_tool_name, "docs__publish");

    // A granted tool the server no longer publishes as granted ends the assembly.
    let gone = build_production_subagent_child_tools(BuildProductionChildToolsInput {
        authority: Some(auth_mixed),
        mcp_mutations_enabled: true,
        mcp_tools: docs_tools().into_iter().take(1).collect(),
        ..Default::default()
    });
    assert!(gone.is_err());
}

/// ts: production child assembly exposes only attended write/edit tools for exact write authority
#[tokio::test]
async fn production_child_assembly_exposes_only_attended_write_edit_tools_for_exact_write_authority() {
    let auth_write = make_authority(SubagentCapabilitySetV2 { workspace_write: true, ..Default::default() }, 1, 60_000);
    let clock = Arc::new(FakeClock::new(1_000));
    let written = Arc::new(AtomicUsize::new(0));
    let edited = Arc::new(AtomicUsize::new(0));
    let wc = Arc::clone(&written);
    let ec = Arc::clone(&edited);
    let write_asm = build_production_subagent_child_tools(BuildProductionChildToolsInput {
        authority: Some(auth_write.clone()),
        clock: Some(clock.clone()),
        executors: ProductionChildToolExecutors {
            write_file: Some(Arc::new(move |_, args| {
                let wc = Arc::clone(&wc);
                Box::pin(async move {
                    wc.fetch_add(1, Ordering::AcqRel);
                    let path = args.get("path").and_then(serde_json::Value::as_str).unwrap_or("");
                    Ok(AgentToolResult::text(format!("wrote {path}")))
                })
            })),
            edit_file: Some(Arc::new(move |_, args| {
                let ec = Arc::clone(&ec);
                Box::pin(async move {
                    ec.fetch_add(1, Ordering::AcqRel);
                    let path = args.get("path").and_then(serde_json::Value::as_str).unwrap_or("");
                    Ok(AgentToolResult::text(format!("edited {path}")))
                })
            })),
            ..Default::default()
        },
        ..Default::default()
    })
    .unwrap();
    let names: Vec<&str> = write_asm.tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, vec!["write_file", "edit_file"]);
    assert_eq!(write_asm.workspace_write_approval_bindings.len(), 2);
    assert!(write_asm.shell_approval_bindings.is_empty());

    let w_res = write_asm.tools[0].invoke("w-1", json!({ "path": "a.txt", "content": "hi" })).await.unwrap();
    assert_eq!(result_text(&w_res), "wrote a.txt");
    let e_res = write_asm.tools[1]
        .invoke("e-1", json!({ "path": "a.txt", "old_string": "hi", "new_string": "bye" }))
        .await
        .unwrap();
    assert_eq!(result_text(&e_res), "edited a.txt");
    assert_eq!(written.load(Ordering::Acquire), 1);
    assert_eq!(edited.load(Ordering::Acquire), 1);

    // Without real executors, write_file and edit_file fail closed rather than pretending success.
    let no_exec = build_production_subagent_child_tools(BuildProductionChildToolsInput {
        authority: Some(auth_write),
        clock: Some(clock),
        ..Default::default()
    })
    .unwrap();
    assert!(no_exec.tools[0].invoke("w-2", json!({ "path": "a.txt", "content": "hi" })).await.is_err());
    assert!(
        no_exec.tools[1].invoke("e-2", json!({ "path": "a.txt", "old_string": "a", "new_string": "b" })).await.is_err()
    );
}

/// ts: production child assembly exposes exact run_command only behind positive shell activation
#[tokio::test]
async fn production_child_assembly_exposes_exact_run_command_only_behind_positive_shell_activation() {
    let auth_shell = make_authority(SubagentCapabilitySetV2 { shell: true, ..Default::default() }, 1, 60_000);
    assert!(
        build_production_subagent_child_tools(BuildProductionChildToolsInput {
            authority: Some(auth_shell.clone()),
            shell_enabled: false,
            ..Default::default()
        })
        .is_err()
    );
    let clock = Arc::new(FakeClock::new(1_000));
    let ran = Arc::new(AtomicUsize::new(0));
    let rc = Arc::clone(&ran);
    let shell_asm = build_production_subagent_child_tools(BuildProductionChildToolsInput {
        authority: Some(auth_shell.clone()),
        shell_enabled: true,
        clock: Some(clock.clone()),
        executors: ProductionChildToolExecutors {
            run_command: Some(Arc::new(move |_, args| {
                let rc = Arc::clone(&rc);
                Box::pin(async move {
                    rc.fetch_add(1, Ordering::AcqRel);
                    let cmd = args.get("command").and_then(serde_json::Value::as_str).unwrap_or("");
                    Ok(AgentToolResult::text(format!("ran:{cmd}")))
                })
            })),
            ..Default::default()
        },
        ..Default::default()
    })
    .unwrap();
    assert_eq!(shell_asm.tools.len(), 1);
    assert_eq!(shell_asm.tools[0].name, "run_command");
    assert_eq!(shell_asm.shell_approval_bindings.len(), 1);
    let out = shell_asm.tools[0].invoke("sh-1", json!({ "command": "echo hi" })).await.unwrap();
    assert_eq!(result_text(&out), "ran:echo hi");
    assert_eq!(ran.load(Ordering::Acquire), 1);

    // Without a real shell executor, run_command fails closed rather than pretending "ok".
    let no_exec = build_production_subagent_child_tools(BuildProductionChildToolsInput {
        authority: Some(auth_shell),
        shell_enabled: true,
        clock: Some(clock),
        ..Default::default()
    })
    .unwrap();
    assert!(no_exec.tools[0].invoke("sh-2", json!({ "command": "echo hi" })).await.is_err());
}

/// A session that owns what the runner gives it, as the real harness does: its tools and hooks
/// for as long as it lives, and every listener.
struct OwningChild {
    _spec: SubagentChildSpec,
    listeners: std::sync::Mutex<Vec<SubagentChildEventListener>>,
}

impl SubagentChildSession for OwningChild {
    fn subscribe(&self, listener: SubagentChildEventListener) {
        self.listeners.lock().unwrap().push(listener);
    }
    fn state_messages(&self) -> Vec<SubagentChildMessage> {
        Vec::new()
    }
    fn prompt<'a>(
        &'a self,
        _prompt: String,
    ) -> std::pin::Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>> {
        Box::pin(async { Ok(()) })
    }
    fn cancel(&self) {}
}

/// Every finished helper kept its session, and the app's stores behind it, until the app exited.
#[tokio::test]
async fn a_finished_helper_lets_go_of_its_session() {
    let made: Arc<std::sync::Mutex<Option<std::sync::Weak<OwningChild>>>> = Arc::default();
    let made_by_run = Arc::clone(&made);
    let input = SubagentChildSessionInput {
        chat_id: "chat-test".to_owned(),
        generation_id: "generation-test".to_owned(),
        workspace_root: "/unused".to_owned(),
        permission: "full".to_owned(),
        thinking_level: "high".to_owned(),
        context_mode: SubagentContextModeV2::Fresh,
        request: SubagentTaskRequest {
            previous_run_id: None,
            role: SubagentRole::Scout,
            label: "Release".to_owned(),
            task: "Investigate.".to_owned(),
            max_turns: None,
            capabilities: None,
            model: None,
            effort: None,
            worktree: None,
            output_schema: None,
            acceptance: None,
            agent: None,
        },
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
        build_tools: Arc::new(|| {
            Box::pin(async {
                Ok(ProductionChildToolsAssembly {
                    tools: Vec::new(),
                    outbound_approval_bindings: Vec::new(),
                    workspace_write_approval_bindings: Vec::new(),
                    mcp_mutation_approval_bindings: Vec::new(),
                    shell_approval_bindings: Vec::new(),
                })
            })
        }),
        create_child: Arc::new(move |spec| {
            let child = Arc::new(OwningChild { _spec: spec, listeners: std::sync::Mutex::default() });
            *made_by_run.lock().unwrap() = Some(Arc::downgrade(&child));
            child
        }),
        options: SubagentChildSessionOptions::default(),
    };

    drop(run_subagent_child_session(input).await);
    // The prompt task the runner spawned drops its own handle once it has finished.
    tokio::task::yield_now().await;

    let session = made.lock().unwrap().take().expect("the runner created a session");
    assert!(session.upgrade().is_none(), "a finished helper still holds its session");
}
