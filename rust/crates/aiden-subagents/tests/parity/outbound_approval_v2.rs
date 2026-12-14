//! port-of: main/services/subagents/outbound-approval-v2.test.ts
use std::sync::{Arc, Mutex};

use aiden_core::Clock;
use aiden_subagents::approval_v2::SubagentApprovalLedgerV2;
use aiden_subagents::authority_v2::{
    CreateSubagentAuthorityV2Input, SubagentAuthorityV2, SubagentBudgetV2, SubagentCapabilitySetV2,
    SubagentMcpDestructiveProfileV2, SubagentMcpIdempotencyProfileV2, SubagentMcpMutationClassificationV2,
    SubagentMcpMutationEffectProfileV2, SubagentMcpOpenWorldProfileV2, SubagentMcpScopeV2, SubagentMcpTaskSupportV2,
    SubagentMcpToolScopeV2, create_subagent_authority_v2, subagent_mcp_effect_profile_fingerprint_v2,
};
use aiden_subagents::outbound_approval_v2::{
    BeforeToolCallBlock, OutboundBeforeToolCallContext, OutboundConsumeInput, SubagentOutboundApprovalBrokerV2,
    SubagentOutboundApprovalPromptV2, SubagentOutboundMcpBindingV2, SubagentOutboundToolBindingV2,
    SubagentOutboundToolKindV2,
};
use aiden_subagents::wire::{SubagentContextModeV2, SubagentExecutionModeV2};
use aiden_testkit::FakeClock;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

fn hash_a() -> String {
    "a".repeat(64)
}
fn hash_b() -> String {
    "b".repeat(64)
}

fn make_ledger(clock: &FakeClock, id: &'static str) -> Arc<Mutex<SubagentApprovalLedgerV2>> {
    let c = clock.clone();
    Arc::new(Mutex::new(SubagentApprovalLedgerV2::with_hooks(
        Arc::new(move || c.now_ms()),
        Arc::new(move || id.to_owned()),
    )))
}

fn default_authority() -> SubagentAuthorityV2 {
    make_authority(SubagentExecutionModeV2::Foreground, 1, None, 1, 1)
}

fn make_authority(
    execution: SubagentExecutionModeV2,
    depth: u32,
    parent_run_id: Option<String>,
    authority_revision: u32,
    max_depth: u32,
) -> SubagentAuthorityV2 {
    create_subagent_authority_v2(CreateSubagentAuthorityV2Input {
        grant_id: "grant-1".to_owned(),
        tree_root_id: parent_run_id.clone().unwrap_or_else(|| "tree-1".to_owned()),
        run_id: "run-1".to_owned(),
        parent_run_id,
        depth,
        authority_revision,
        generation_id: "generation-1".to_owned(),
        chat_id: "chat-1".to_owned(),
        workspace_id: "workspace-1".to_owned(),
        workspace_revision: "workspace-revision-1".to_owned(),
        owner_document_id: "document-1".to_owned(),
        provider_fingerprint: "provider-1".to_owned(),
        model_fingerprint: "model-1".to_owned(),
        context_revision: "context-1".to_owned(),
        execution,
        context: SubagentContextModeV2::Fresh,
        thinking_level: "medium".to_owned(),
        capabilities: SubagentCapabilitySetV2 {
            workspace_read: true,
            workspace_write: false,
            shell: false,
            web: true,
            delegation: false,
            mcp: vec![SubagentMcpScopeV2 {
                server_id: "docs".to_owned(),
                connection_fingerprint: hash_a(),
                tools: vec![SubagentMcpToolScopeV2::Read { tool_name: "search".to_owned(), schema_hash: hash_b() }],
            }],
        },
        budgets: SubagentBudgetV2 {
            deadline_ms: 10_000,
            max_turns: 4,
            max_tool_calls: 4,
            max_output_chars: 4_000,
            max_tokens: 4_000,
            max_launches: 1,
            max_depth,
            max_active: 1,
            max_queued: 1,
            max_network_operations: 2,
        },
        expires_at: 10_000,
    })
    .expect("valid authority")
}

fn web_binding() -> SubagentOutboundToolBindingV2 {
    SubagentOutboundToolBindingV2 {
        tool_name: "web_search".to_owned(),
        kind: SubagentOutboundToolKindV2::Web,
        mcp: None,
    }
}

fn mcp_binding(tool: SubagentMcpToolScopeV2) -> SubagentOutboundToolBindingV2 {
    SubagentOutboundToolBindingV2 {
        tool_name: "mcp_docs_search".to_owned(),
        kind: SubagentOutboundToolKindV2::Mcp,
        mcp: Some(SubagentOutboundMcpBindingV2 {
            server_id: "docs".to_owned(),
            connection_fingerprint: hash_a(),
            tool,
        }),
    }
}

fn call_ctx(tool_name: &str, args: Value, id: &str) -> OutboundBeforeToolCallContext {
    OutboundBeforeToolCallContext { tool_call_id: id.to_owned(), tool_name: tool_name.to_owned(), args }
}

/// ts: foreground web pauses on the owner renderer and consumes one exact approval
#[tokio::test]
async fn foreground_web_pauses_on_the_owner_renderer_and_consumes_one_exact_approval() {
    let granted = default_authority();
    let clock = FakeClock::new(1_000);
    let ledger = make_ledger(&clock, "ledger-1");
    let prompts: Arc<Mutex<Vec<SubagentOutboundApprovalPromptV2>>> = Arc::new(Mutex::new(Vec::new()));
    let owners: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let p_clone = Arc::clone(&prompts);
    let o_clone = Arc::clone(&owners);
    let g_clone = granted.clone();

    let broker = SubagentOutboundApprovalBrokerV2::new(
        granted,
        "child-1".to_owned(),
        vec![web_binding()],
        Arc::clone(&ledger),
        Arc::new(move |_| Some(g_clone.clone())),
        Arc::new(move |prompt, _cancel, owner| {
            p_clone.lock().unwrap().push(prompt);
            o_clone.lock().unwrap().push(owner);
            Box::pin(async { Ok(true) })
        }),
        Arc::new(clock),
    )
    .expect("broker");

    assert_eq!(
        broker.before_tool_call(&call_ctx("web_search", json!({ "query": "current docs" }), "call-1"), None).await,
        None
    );
    assert_eq!(*owners.lock().unwrap(), vec!["document-1".to_owned()]);
    assert_eq!(
        *prompts.lock().unwrap(),
        vec![SubagentOutboundApprovalPromptV2 {
            stream_id: "generation-1".to_owned(),
            tool_call_id: "call-1".to_owned(),
            tool_name: "web_search".to_owned(),
            summary: "Search the public web\nQuery: \"current docs\"\nResults: 5".to_owned(),
        }]
    );
    assert_eq!(ledger.lock().unwrap().pending_count(), 1);

    broker
        .consume(&OutboundConsumeInput {
            tool_call_id: "call-1".to_owned(),
            tool_name: "web_search".to_owned(),
            arguments: json!({ "query": "current docs" }),
        })
        .expect("consume");
    assert_eq!(ledger.lock().unwrap().pending_count(), 0);

    let replay_err = broker
        .consume(&OutboundConsumeInput {
            tool_call_id: "call-1".to_owned(),
            tool_name: "web_search".to_owned(),
            arguments: json!({ "query": "current docs" }),
        })
        .unwrap_err();
    assert!(replay_err.contains("one-shot"));

    assert_eq!(
        broker.before_tool_call(&call_ctx("read_file", json!({ "path": "README.md" }), "call-2"), None).await,
        None
    );
    assert_eq!(prompts.lock().unwrap().len(), 1);
}

/// ts: denial and cancellation block without leaving a reusable grant
#[tokio::test]
async fn denial_and_cancellation_block_without_leaving_a_reusable_grant() {
    let granted = default_authority();
    let clock = FakeClock::new(1_000);
    let ledger = make_ledger(&clock, "ledger-deny");
    let g_clone = granted.clone();
    let broker = SubagentOutboundApprovalBrokerV2::new(
        granted,
        "child-1".to_owned(),
        vec![web_binding()],
        Arc::clone(&ledger),
        Arc::new(move |_| Some(g_clone.clone())),
        Arc::new(|_, _, _| Box::pin(async { Ok(false) })),
        Arc::new(clock),
    )
    .expect("broker");

    assert_eq!(
        broker.before_tool_call(&call_ctx("web_search", json!({ "query": "current docs" }), "call-1"), None).await,
        Some(BeforeToolCallBlock { block: true, reason: "The user denied this subagent action.".to_owned() })
    );
    assert_eq!(ledger.lock().unwrap().pending_count(), 0);

    let cancel = CancellationToken::new();
    cancel.cancel();
    assert_eq!(
        broker.before_tool_call(&call_ctx("web_search", json!({ "query": "again" }), "call-2"), Some(cancel)).await,
        Some(BeforeToolCallBlock { block: true, reason: "This subagent action was cancelled.".to_owned() })
    );
    assert_eq!(ledger.lock().unwrap().pending_count(), 0);
}

/// ts: argument mutation, expiry, authority revision drift, and revocation fail closed
#[tokio::test]
async fn argument_mutation_expiry_authority_revision_drift_and_revocation_fail_closed() {
    let original = default_authority();
    let clock = FakeClock::new(1_000);
    let args_state = Arc::new(Mutex::new(json!({ "query": "approved" })));
    let args_for_req = Arc::clone(&args_state);
    let orig1 = original.clone();
    let mutation_broker = SubagentOutboundApprovalBrokerV2::new(
        original.clone(),
        "child-1".to_owned(),
        vec![web_binding()],
        make_ledger(&clock, "ledger-mutation"),
        Arc::new(move |_| Some(orig1.clone())),
        Arc::new(move |_, _, _| {
            *args_for_req.lock().unwrap() = json!({ "query": "changed" });
            Box::pin(async { Ok(true) })
        }),
        Arc::new(clock.clone()),
    )
    .unwrap();
    let res = mutation_broker
        .before_tool_call_with_args_provider("call-1", "web_search", || args_state.lock().unwrap().clone(), None)
        .await
        .expect("must block on mutation");
    assert!(res.reason.contains("no longer matches"), "got: {}", res.reason);

    let current = Arc::new(Mutex::new(Some(original.clone())));
    let cur_read = Arc::clone(&current);
    let cur_mut = Arc::clone(&current);
    let drift_broker = SubagentOutboundApprovalBrokerV2::new(
        original.clone(),
        "child-1".to_owned(),
        vec![web_binding()],
        make_ledger(&clock, "ledger-drift"),
        Arc::new(move |_| cur_read.lock().unwrap().clone()),
        Arc::new(move |_, _, _| {
            *cur_mut.lock().unwrap() = Some(make_authority(SubagentExecutionModeV2::Foreground, 1, None, 2, 1));
            Box::pin(async { Ok(true) })
        }),
        Arc::new(clock.clone()),
    )
    .unwrap();
    let res = drift_broker
        .before_tool_call(&call_ctx("web_search", json!({ "query": "ok" }), "call-1"), None)
        .await
        .expect("must block on drift");
    assert!(res.reason.contains("changed after approval"), "got: {}", res.reason);

    let clock_exp = FakeClock::new(1_000);
    let clock_for_req = clock_exp.clone();
    let orig2 = original.clone();
    let expiry_broker = SubagentOutboundApprovalBrokerV2::new(
        original.clone(),
        "child-1".to_owned(),
        vec![web_binding()],
        make_ledger(&clock_exp, "ledger-expiry"),
        Arc::new(move |_| Some(orig2.clone())),
        Arc::new(move |_, _, _| {
            clock_for_req.set_now_ms(10_000);
            Box::pin(async { Ok(true) })
        }),
        Arc::new(clock_exp),
    )
    .unwrap();
    let res = expiry_broker
        .before_tool_call(&call_ctx("web_search", json!({ "query": "ok" }), "call-1"), None)
        .await
        .expect("must block on expiry");
    assert!(res.reason.contains("changed after approval"), "got: {}", res.reason);

    let revoked_broker = SubagentOutboundApprovalBrokerV2::new(
        original,
        "child-1".to_owned(),
        vec![web_binding()],
        make_ledger(&clock, "ledger-revoked"),
        Arc::new(|_| None),
        Arc::new(|_, _, _| Box::pin(async { Ok(true) })),
        Arc::new(clock),
    )
    .unwrap();
    let res = revoked_broker
        .before_tool_call(&call_ctx("web_search", json!({ "query": "ok" }), "call-1"), None)
        .await
        .expect("must block on revocation");
    assert!(res.reason.contains("expired or was revoked"), "got: {}", res.reason);
}

/// ts: execute-time mutation and replay are blocked after renderer authorization
#[tokio::test]
async fn execute_time_mutation_and_replay_are_blocked_after_renderer_authorization() {
    let granted = default_authority();
    let clock = FakeClock::new(1_000);
    let ledger = make_ledger(&clock, "ledger-effect");
    let g_clone = granted.clone();
    let broker = SubagentOutboundApprovalBrokerV2::new(
        granted,
        "child-1".to_owned(),
        vec![web_binding()],
        Arc::clone(&ledger),
        Arc::new(move |_| Some(g_clone.clone())),
        Arc::new(|_, _, _| Box::pin(async { Ok(true) })),
        Arc::new(clock),
    )
    .unwrap();

    assert_eq!(
        broker.before_tool_call(&call_ctx("web_search", json!({ "query": "approved" }), "call-effect"), None).await,
        None
    );
    let err = broker
        .consume(&OutboundConsumeInput {
            tool_call_id: "call-effect".to_owned(),
            tool_name: "web_search".to_owned(),
            arguments: json!({ "query": "changed-after-hook" }),
        })
        .unwrap_err();
    assert!(err.contains("expired, changed, was revoked, or was already used"));
    let replay = broker
        .consume(&OutboundConsumeInput {
            tool_call_id: "call-effect".to_owned(),
            tool_name: "web_search".to_owned(),
            arguments: json!({ "query": "approved" }),
        })
        .unwrap_err();
    assert!(replay.contains("one-shot"));
    assert_eq!(ledger.lock().unwrap().pending_count(), 0);
}

/// ts: only exact read MCP bindings under a foreground authority can be assembled
#[tokio::test]
async fn only_exact_read_mcp_bindings_under_a_foreground_authority_can_be_assembled() {
    let granted = default_authority();
    let clock = FakeClock::new(1_000);
    let ledger = make_ledger(&clock, "ledger-mcp");
    let summaries = Arc::new(Mutex::new(Vec::new()));
    let s_clone = Arc::clone(&summaries);
    let g_clone = granted.clone();
    let broker = SubagentOutboundApprovalBrokerV2::new(
        granted.clone(),
        "child-1".to_owned(),
        vec![mcp_binding(SubagentMcpToolScopeV2::Read { tool_name: "search".to_owned(), schema_hash: hash_b() })],
        Arc::clone(&ledger),
        Arc::new(move |_| Some(g_clone.clone())),
        Arc::new(move |prompt, _, _| {
            s_clone.lock().unwrap().push(prompt.summary);
            Box::pin(async { Ok(true) })
        }),
        Arc::new(clock.clone()),
    )
    .unwrap();

    assert_eq!(
        broker.before_tool_call(&call_ctx("mcp_docs_search", json!({ "term": "one" }), "call-1"), None).await,
        None
    );
    broker
        .consume(&OutboundConsumeInput {
            tool_call_id: "call-1".to_owned(),
            tool_name: "mcp_docs_search".to_owned(),
            arguments: json!({ "term": "one" }),
        })
        .expect("consume mcp");
    assert_eq!(
        *summaries.lock().unwrap(),
        vec![
            "Call server-declared read-only MCP tool docs:search\nThe configured server controls the actual effect.\nArguments: {\"term\":\"one\"}".to_owned()
        ]
    );

    let too_large = broker
        .before_tool_call(&call_ctx("mcp_docs_search", json!({ "term": "x".repeat(9_000) }), "call-large"), None)
        .await
        .expect("too large blocked");
    assert!(too_large.reason.contains("too large to review"));
    assert_eq!(summaries.lock().unwrap().len(), 1);

    let classification = SubagentMcpMutationClassificationV2::UnprovenMutating;
    let destructive = SubagentMcpDestructiveProfileV2::Unknown;
    let idempotency = SubagentMcpIdempotencyProfileV2::NotDeclared;
    let open_world = SubagentMcpOpenWorldProfileV2::Unknown;
    let task_support = SubagentMcpTaskSupportV2::Optional;
    let mut_tool = SubagentMcpToolScopeV2::Mutating {
        tool_name: "search".to_owned(),
        schema_hash: hash_b(),
        effect_profile: SubagentMcpMutationEffectProfileV2 {
            classification,
            destructive,
            idempotency,
            open_world,
            task_support,
            fingerprint: subagent_mcp_effect_profile_fingerprint_v2(
                classification,
                destructive,
                idempotency,
                open_world,
                task_support,
            ),
        },
    };
    let g_err = granted.clone();
    let err = SubagentOutboundApprovalBrokerV2::new(
        granted.clone(),
        "child-1".to_owned(),
        vec![mcp_binding(mut_tool)],
        Arc::clone(&ledger),
        Arc::new(move |_| Some(g_err.clone())),
        Arc::new(|_, _, _| Box::pin(async { Ok(true) })),
        Arc::new(clock.clone()),
    )
    .err()
    .expect("mutating mcp rejected");
    assert!(err.contains("exceeds its authority"));

    let bg_d1 = make_authority(SubagentExecutionModeV2::Background, 1, None, 1, 1);
    let bg_d1_c = bg_d1.clone();
    assert!(
        SubagentOutboundApprovalBrokerV2::new(
            bg_d1,
            "child-bg-1".to_owned(),
            vec![web_binding()],
            Arc::clone(&ledger),
            Arc::new(move |_| Some(bg_d1_c.clone())),
            Arc::new(|_, _, _| Box::pin(async { Ok(true) })),
            Arc::new(clock.clone()),
        )
        .is_ok()
    );

    let bg_d2 = make_authority(SubagentExecutionModeV2::Background, 2, Some("parent-run-1".to_owned()), 1, 2);
    let g_err2 = granted;
    let err2 = SubagentOutboundApprovalBrokerV2::new(
        bg_d2,
        "child-1".to_owned(),
        vec![web_binding()],
        ledger,
        Arc::new(move |_| Some(g_err2.clone())),
        Arc::new(|_, _, _| Box::pin(async { Ok(true) })),
        Arc::new(clock),
    )
    .err()
    .expect("nested background rejected");
    assert!(err2.contains("exceeds its authority"));
}

/// ts: wrong-tool consumption denies the common ledger entry before rejecting
#[tokio::test]
async fn wrong_tool_consumption_denies_the_common_ledger_entry_before_rejecting() {
    let granted = default_authority();
    let clock = FakeClock::new(1_000);
    let ledger = make_ledger(&clock, "ledger-wrong-tool");
    let g_clone = granted.clone();
    let broker = SubagentOutboundApprovalBrokerV2::new(
        granted,
        "child-1".to_owned(),
        vec![web_binding()],
        Arc::clone(&ledger),
        Arc::new(move |_| Some(g_clone.clone())),
        Arc::new(|_, _, _| Box::pin(async { Ok(true) })),
        Arc::new(clock),
    )
    .unwrap();

    assert_eq!(
        broker.before_tool_call(&call_ctx("web_search", json!({ "query": "approved" }), "call-wrong-tool"), None).await,
        None
    );
    assert_eq!(ledger.lock().unwrap().pending_count(), 1);
    let err = broker
        .consume(&OutboundConsumeInput {
            tool_call_id: "call-wrong-tool".to_owned(),
            tool_name: "mcp_docs_search".to_owned(),
            arguments: json!({ "query": "approved" }),
        })
        .unwrap_err();
    assert!(err.contains("one-shot approval"));
    assert_eq!(ledger.lock().unwrap().pending_count(), 0);
}
