//! port-of: main/services/subagents/subagent-mcp-mutation.test.ts
//!
//! Like the TS file, the broker cases drive the production `SubagentMcpMutationBrokerV2` against
//! the TS harness's remote host and recording journal (the remote MCP server is the boundary);
//! the last case drives the production `create_subagent_mcp_mutation_host`.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_json::{Object, Value, json};
use aiden_mcp::server::{McpServer, McpTransport};
use aiden_subagent_tools::mcp::mutation::{
    McpDispatchError, McpMutationApprovalDescriptor, McpMutationBeforeToolCallBlock, McpMutationBeforeToolCallContext,
    McpMutationExecuteInput, SubagentMcpMutationBindingV2, SubagentMcpMutationBrokerV2,
    SubagentMcpMutationBrokerV2Input, SubagentMcpMutationHostV2, SubagentMcpMutationInspectionV2,
    SubagentMcpMutationJournalV2, SubagentMcpMutationRemoteSessionV2, SubagentMcpMutationToolScopeV2,
};
use aiden_subagent_tools::mcp::mutation_host_core::create_subagent_mcp_mutation_host;
use aiden_subagent_tools::mcp::read::{
    FenceFn, SubagentMcpClientPort, SubagentMcpReadError, SubagentMcpReadErrorCode, SubagentMcpReadHost,
};
use aiden_subagents::approval_v2::SubagentApprovalLedgerV2;
use aiden_subagents::authority_v2::{
    SubagentAuthorityV2, SubagentBudgetV2, SubagentCapabilitySetV2, SubagentMcpDestructiveProfileV2,
    SubagentMcpIdempotencyProfileV2, SubagentMcpMutationClassificationV2, SubagentMcpMutationEffectProfileV2,
    SubagentMcpOpenWorldProfileV2, SubagentMcpScopeV2, SubagentMcpTaskSupportV2, SubagentMcpToolScopeV2,
    subagent_mcp_effect_profile_fingerprint_v2,
};
use aiden_subagents::effect_v2::{
    DurableSubagentEffectOwnerV2, FinishDurableSubagentEffectV2Input, McpToolCallNotSentError,
    PrepareDurableSubagentEffectV2Input,
};
use aiden_subagents::safe_text::is_safe_subagent_identifier;
use aiden_subagents::wire::{SubagentContextModeV2, SubagentExecutionModeV2};
use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

/// `effectProfile` (TS `profileFacts` + fingerprint).
fn effect_profile() -> SubagentMcpMutationEffectProfileV2 {
    SubagentMcpMutationEffectProfileV2 {
        classification: SubagentMcpMutationClassificationV2::DeclaredMutating,
        destructive: SubagentMcpDestructiveProfileV2::Destructive,
        idempotency: SubagentMcpIdempotencyProfileV2::Idempotent,
        open_world: SubagentMcpOpenWorldProfileV2::Open,
        task_support: SubagentMcpTaskSupportV2::Optional,
        fingerprint: subagent_mcp_effect_profile_fingerprint_v2(
            SubagentMcpMutationClassificationV2::DeclaredMutating,
            SubagentMcpDestructiveProfileV2::Destructive,
            SubagentMcpIdempotencyProfileV2::Idempotent,
            SubagentMcpOpenWorldProfileV2::Open,
            SubagentMcpTaskSupportV2::Optional,
        ),
    }
}

const CHILD_TOOL: &str = "mcp_docs_publish";

fn binding() -> SubagentMcpMutationBindingV2 {
    SubagentMcpMutationBindingV2 {
        child_agent_tool_name: CHILD_TOOL.to_owned(),
        server_id: "docs".to_owned(),
        connection_fingerprint: "a".repeat(64),
        tool: SubagentMcpMutationToolScopeV2 {
            tool_name: "publish".to_owned(),
            schema_hash: "b".repeat(64),
            effect_profile: effect_profile(),
        },
    }
}

fn authority() -> SubagentAuthorityV2 {
    let b = binding();
    SubagentAuthorityV2 {
        version: 2,
        grant_id: "grant-1".to_owned(),
        tree_root_id: "tree-1".to_owned(),
        run_id: "run-1".to_owned(),
        parent_run_id: None,
        depth: 1,
        authority_revision: 1,
        generation_id: "generation-1".to_owned(),
        chat_id: "chat-1".to_owned(),
        workspace_id: "workspace-1".to_owned(),
        workspace_revision: "workspace-revision-1".to_owned(),
        owner_document_id: "document-1".to_owned(),
        provider_fingerprint: "provider-fingerprint".to_owned(),
        model_fingerprint: "model-fingerprint".to_owned(),
        context_revision: "context-revision".to_owned(),
        execution: SubagentExecutionModeV2::Foreground,
        context: SubagentContextModeV2::Fresh,
        thinking_level: "high".to_owned(),
        capabilities: SubagentCapabilitySetV2 {
            workspace_read: true,
            workspace_write: false,
            shell: false,
            web: false,
            delegation: false,
            mcp: vec![SubagentMcpScopeV2 {
                server_id: b.server_id,
                connection_fingerprint: b.connection_fingerprint,
                tools: vec![SubagentMcpToolScopeV2::Mutating {
                    tool_name: b.tool.tool_name,
                    schema_hash: b.tool.schema_hash,
                    effect_profile: b.tool.effect_profile,
                }],
            }],
        },
        budgets: SubagentBudgetV2 {
            deadline_ms: 60_000,
            max_turns: 24,
            max_tool_calls: 64,
            max_output_chars: 120_000,
            max_tokens: 200_000,
            max_launches: 8,
            max_depth: 2,
            max_active: 4,
            max_queued: 8,
            max_network_operations: 2,
        },
        expires_at: 10_000,
    }
}

fn inspection() -> SubagentMcpMutationInspectionV2 {
    let b = binding();
    let mut properties = Object::new();
    properties.insert("document", json!({ "type": "string" }));
    let mut input_schema = Object::new();
    input_schema.insert("type", json!("object"));
    input_schema.insert("properties", Value::Object(properties));
    SubagentMcpMutationInspectionV2 {
        server_id: b.server_id,
        connection_fingerprint: b.connection_fingerprint,
        tool_name: b.tool.tool_name,
        schema_hash: b.tool.schema_hash,
        effect_profile: effect_profile(),
        input_schema,
    }
}

fn tool_context() -> McpMutationBeforeToolCallContext {
    McpMutationBeforeToolCallContext {
        tool_call_id: "call-1".to_owned(),
        tool_name: CHILD_TOOL.to_owned(),
        args: json!({ "document": "release" }),
    }
}

fn exact_call() -> McpMutationExecuteInput {
    McpMutationExecuteInput {
        tool_call_id: "call-1".to_owned(),
        tool_name: CHILD_TOOL.to_owned(),
        arguments: json!({ "document": "release" }),
        signal: None,
    }
}

type DispatchFuture = Pin<Box<dyn Future<Output = Result<Value, McpDispatchError>> + Send>>;
type InspectHook = Arc<dyn Fn(usize, usize) -> SubagentMcpMutationInspectionV2 + Send + Sync>;
type DispatchHook = Arc<dyn Fn(FenceFn, CancellationToken) -> DispatchFuture + Send + Sync>;
type RedactHook = Arc<dyn Fn(&str, usize) -> String + Send + Sync>;

/// A UUID that makes no safe identifier: part of it could hide encoded text.
const REFUSED_UUID: &str = "00000000-0000-4000-8000-00000000001f";

/// TS `HarnessOptions`.
#[derive(Default, Clone)]
struct HarnessOptions {
    request_approval: Option<bool>,
    prior_unknown: bool,
    timeout_ms: Option<u64>,
    network_allowed: Option<bool>,
    inspect: Option<InspectHook>,
    dispatch: Option<DispatchHook>,
    redact: Option<RedactHook>,
    fail_journal: Option<&'static str>,
    refused_uuid_first: bool,
}

#[derive(Default)]
struct Counters {
    raw_calls: AtomicUsize,
    network_calls: AtomicUsize,
    session_count: AtomicUsize,
    inspection_count: AtomicUsize,
}

/// The TS harness journal: records each transition by name and fails the one `failJournal` names.
struct RecordingJournal {
    transitions: Arc<Mutex<Vec<String>>>,
    fail: Option<&'static str>,
}

impl RecordingJournal {
    fn record(&self, transition: &str) -> Result<(), String> {
        self.transitions.lock().unwrap().push(transition.to_owned());
        if self.fail == Some(transition) { Err("persist failed".to_owned()) } else { Ok(()) }
    }
}

#[async_trait]
impl SubagentMcpMutationJournalV2 for RecordingJournal {
    async fn prepare_effect(&self, input: PrepareDurableSubagentEffectV2Input) -> Result<(), String> {
        // `SubagentRunStoreV2::prepare_effect` refuses such an input.
        if !is_safe_subagent_identifier(&input.effect_id) {
            return Err("Invalid durable subagent V2 effect preparation.".to_owned());
        }
        self.record("prepared")
    }
    async fn authorize_effect(&self, _owner: DurableSubagentEffectOwnerV2) -> Result<(), String> {
        self.record("authorized")
    }
    async fn mark_effect_dispatch_started(&self, _owner: DurableSubagentEffectOwnerV2) -> Result<(), String> {
        self.record("dispatch_started")
    }
    async fn cancel_effect_before_dispatch(
        &self,
        _owner: DurableSubagentEffectOwnerV2,
        _unsent: Option<&McpToolCallNotSentError>,
    ) -> Result<(), String> {
        self.transitions.lock().unwrap().push("cancelled_before_dispatch".to_owned());
        Ok(())
    }
    async fn finish_effect(&self, input: FinishDurableSubagentEffectV2Input) -> Result<(), String> {
        let state = aiden_json::to_value(&input.state).unwrap();
        self.record(state.as_str().unwrap())
    }
}

/// The TS harness's remote session.
struct HarnessSession {
    index: usize,
    raw_result: Value,
    options: HarnessOptions,
    counters: Arc<Counters>,
}

#[async_trait]
impl SubagentMcpMutationRemoteSessionV2 for HarnessSession {
    async fn inspect(&self, _signal: &CancellationToken) -> Result<SubagentMcpMutationInspectionV2, String> {
        let count = self.counters.inspection_count.fetch_add(1, Ordering::SeqCst) + 1;
        Ok(self.options.inspect.as_ref().map_or_else(inspection, |inspect| inspect(self.index, count)))
    }
    async fn dispatch_raw(
        &self,
        _tool_name: &str,
        _arguments: Object,
        signal: &CancellationToken,
        before_raw_bytes: FenceFn,
        _before_retry: Option<FenceFn>,
    ) -> Result<Value, McpDispatchError> {
        if let Some(dispatch) = &self.options.dispatch {
            let dispatched = dispatch(before_raw_bytes, signal.clone());
            self.counters.raw_calls.fetch_add(1, Ordering::SeqCst);
            return dispatched.await;
        }
        before_raw_bytes().map_err(|e| McpDispatchError::NotSent(McpToolCallNotSentError(e)))?;
        self.counters.raw_calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.raw_result.clone())
    }
    fn redact_credential_text(&self, text: &str) -> String {
        self.options.redact.as_ref().map_or_else(|| text.to_owned(), |redact| redact(text, self.index))
    }
    async fn close(&self) -> Result<(), String> {
        Ok(())
    }
}

struct HarnessHost {
    raw_result: Value,
    options: HarnessOptions,
    counters: Arc<Counters>,
}

#[async_trait]
impl SubagentMcpMutationHostV2 for HarnessHost {
    async fn open_fresh_session(
        &self,
        _binding: &SubagentMcpMutationBindingV2,
        _signal: &CancellationToken,
    ) -> Result<Arc<dyn SubagentMcpMutationRemoteSessionV2>, String> {
        let index = self.counters.session_count.fetch_add(1, Ordering::SeqCst) + 1;
        Ok(Arc::new(HarnessSession {
            index,
            raw_result: self.raw_result.clone(),
            options: self.options.clone(),
            counters: Arc::clone(&self.counters),
        }))
    }
}

struct Run {
    gate: SubagentMcpMutationBrokerV2,
    transitions: Arc<Mutex<Vec<String>>>,
    approval_prompts: Arc<Mutex<Vec<McpMutationApprovalDescriptor>>>,
    counters: Arc<Counters>,
    current: Arc<Mutex<SubagentAuthorityV2>>,
    clock: Arc<AtomicI64>,
}

impl Run {
    fn raw_calls(&self) -> usize {
        self.counters.raw_calls.load(Ordering::SeqCst)
    }
    fn network_calls(&self) -> usize {
        self.counters.network_calls.load(Ordering::SeqCst)
    }
    fn session_count(&self) -> usize {
        self.counters.session_count.load(Ordering::SeqCst)
    }
    fn transitions(&self) -> Vec<String> {
        self.transitions.lock().unwrap().clone()
    }
    fn last_transition(&self) -> Option<String> {
        self.transitions.lock().unwrap().last().cloned()
    }
    fn last_two(&self) -> Vec<String> {
        let all = self.transitions();
        all[all.len().saturating_sub(2)..].to_vec()
    }
    fn revoke(&self) {
        self.current.lock().unwrap().authority_revision = 2;
    }
    fn advance_to(&self, value: i64) {
        self.clock.store(value, Ordering::SeqCst);
    }
}

fn published() -> Value {
    json!({ "isError": false, "content": [{ "type": "text", "text": "Published." }] })
}

fn harness(raw_result: Value, options: HarnessOptions) -> Run {
    let current = Arc::new(Mutex::new(authority()));
    let clock = Arc::new(AtomicI64::new(100));
    let counters = Arc::new(Counters::default());
    let transitions = Arc::new(Mutex::new(Vec::new()));
    let approval_prompts = Arc::new(Mutex::new(Vec::new()));
    let ledger_clock = Arc::clone(&clock);
    let ledger = Arc::new(Mutex::new(SubagentApprovalLedgerV2::with_hooks(
        Arc::new(move || ledger_clock.load(Ordering::SeqCst)),
        Arc::new(|| "approval-1".to_owned()),
    )));
    let current_c = Arc::clone(&current);
    let counters_c = Arc::clone(&counters);
    let prompts_c = Arc::clone(&approval_prompts);
    let clock_c = Arc::clone(&clock);
    let network_allowed = options.network_allowed.unwrap_or(true);
    let approve = options.request_approval.unwrap_or(true);
    let prior_unknown = options.prior_unknown;
    let refused_uuid_first = AtomicBool::new(options.refused_uuid_first);
    let gate = SubagentMcpMutationBrokerV2::new(SubagentMcpMutationBrokerV2Input {
        authority: authority(),
        child_id: "child-1".to_owned(),
        child_label: "Publisher".to_owned(),
        bindings: vec![binding()],
        ledger,
        journal: Arc::new(RecordingJournal { transitions: Arc::clone(&transitions), fail: options.fail_journal }),
        host: Arc::new(HarnessHost { raw_result, options: options.clone(), counters: Arc::clone(&counters) }),
        current_authority: Arc::new(move |_| Some(current_c.lock().unwrap().clone())),
        consume_network_operation: Arc::new(move |_| {
            counters_c.network_calls.fetch_add(1, Ordering::SeqCst);
            network_allowed
        }),
        request_approval: Arc::new(move |descriptor, _, _| {
            prompts_c.lock().unwrap().push(descriptor);
            Box::pin(async move { Ok(approve) })
        }),
        find_prior_unknown_effect: Arc::new(move |_| Box::pin(async move { Ok(prior_unknown) })),
        run_signal: None,
        now: Some(Arc::new(move || clock_c.load(Ordering::SeqCst))),
        random_uuid: Some(Arc::new(move || {
            let refused = refused_uuid_first.swap(false, Ordering::SeqCst);
            if refused { REFUSED_UUID.to_owned() } else { "effect-1".to_owned() }
        })),
        timeout_ms: options.timeout_ms,
    })
    .unwrap();
    Run { gate, transitions, approval_prompts, counters, current, clock }
}

fn dispatch_hook<F, Fut>(hook: F) -> Option<DispatchHook>
where
    F: Fn(FenceFn, CancellationToken) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Value, McpDispatchError>> + Send + 'static,
{
    Some(Arc::new(move |fence, signal| Box::pin(hook(fence, signal)) as DispatchFuture))
}

/// The child sees `content[0].text`.
fn assert_matches(result: &Result<String, String>, needle: &str) {
    let text = match result {
        Ok(text) | Err(text) => text,
    };
    assert!(text.contains(needle), "expected {needle:?} in {text:?}");
}

/// ts: mutation broker durably prepares, authorizes, dispatches once, and completes
#[tokio::test]
async fn mutation_broker_durably_prepares_authorizes_dispatches_once_and_completes() {
    let run = harness(published(), HarnessOptions::default());
    assert_eq!(run.gate.before_tool_call(tool_context(), None).await, None);
    let result = run.gate.execute(exact_call()).await;
    assert_eq!(run.transitions(), ["prepared", "authorized", "dispatch_started", "completed"]);
    assert_eq!(run.raw_calls(), 1);
    assert_eq!(run.network_calls(), 1);
    assert_eq!(run.session_count(), 3);
    assert!(result.is_ok());
    assert_matches(&result, "reported that the approved mutation succeeded");
}

/// Not in main (`safeEffectId`, `subagent-mcp-mutation.ts:441`, lets such an id through).
#[tokio::test]
async fn a_random_id_that_the_journal_refuses_is_replaced_before_the_card() {
    let run = harness(published(), HarnessOptions { refused_uuid_first: true, ..HarnessOptions::default() });
    assert_eq!(run.gate.before_tool_call(tool_context(), None).await, None);
    assert!(run.gate.execute(exact_call()).await.is_ok());
    assert_eq!(run.raw_calls(), 1);
}

/// ts: server isError truth is remote_error and never retries
#[tokio::test]
async fn server_is_error_truth_is_remote_error_and_never_retries() {
    let run = harness(
        json!({ "isError": true, "content": [{ "type": "text", "text": "HTTP 500 after write" }] }),
        HarnessOptions::default(),
    );
    run.gate.before_tool_call(tool_context(), None).await;
    let result = run.gate.execute(exact_call()).await;
    assert_eq!(run.last_two(), ["dispatch_started", "remote_error"]);
    assert_eq!(run.raw_calls(), 1);
    assert!(result.is_ok());
    assert_matches(&result, "may still have partially occurred");
}

/// ts: authority drift before dispatch cancels with no remote call
#[tokio::test]
async fn authority_drift_before_dispatch_cancels_with_no_remote_call() {
    let run = harness(published(), HarnessOptions::default());
    run.gate.before_tool_call(tool_context(), None).await;
    run.revoke();
    let result = run.gate.execute(exact_call()).await;
    assert!(result.is_err());
    assert_matches(&result, "cancelled before");
    assert_eq!(run.raw_calls(), 0);
    assert_eq!(run.network_calls(), 0);
    assert_eq!(run.last_transition().as_deref(), Some("cancelled_before_dispatch"));
}

/// ts: denial and pre-dispatch journal failure remain no-effect
#[tokio::test]
async fn denial_and_pre_dispatch_journal_failure_remain_no_effect() {
    let denied = harness(published(), HarnessOptions { request_approval: Some(false), ..HarnessOptions::default() });
    assert_eq!(
        denied.gate.before_tool_call(tool_context(), None).await,
        Some(McpMutationBeforeToolCallBlock {
            block: true,
            reason: "The user denied this subagent MCP mutation.".to_owned()
        })
    );
    assert_eq!(denied.transitions(), ["prepared", "cancelled_before_dispatch"]);
    assert_eq!(denied.raw_calls(), 0);

    let failed =
        harness(published(), HarnessOptions { fail_journal: Some("dispatch_started"), ..HarnessOptions::default() });
    failed.gate.before_tool_call(tool_context(), None).await;
    let result = failed.gate.execute(exact_call()).await;
    assert!(result.is_err());
    assert_matches(&result, "cancelled before");
    assert_eq!(failed.raw_calls(), 0);
    assert_eq!(failed.network_calls(), 0);
    assert_eq!(failed.last_two(), ["dispatch_started", "cancelled_before_dispatch"]);
}

/// ts: cancellation during request preparation blocks the delayed send without spending a network operation
#[tokio::test]
async fn cancellation_during_request_preparation_blocks_the_delayed_send_without_spending_a_network_operation() {
    let controller = CancellationToken::new();
    let held = Arc::new(tokio::sync::Notify::new());
    let ready = Arc::new(tokio::sync::Notify::new());
    let sent = Arc::new(AtomicBool::new(false));
    let delayed: Arc<Mutex<Option<tokio::task::JoinHandle<Result<(), String>>>>> = Arc::default();
    let (held_c, ready_c, sent_c, delayed_c) =
        (Arc::clone(&held), Arc::clone(&ready), Arc::clone(&sent), Arc::clone(&delayed));
    let run = harness(
        published(),
        HarnessOptions {
            dispatch: dispatch_hook(move |before_raw_bytes, _signal| {
                ready_c.notify_one();
                // `delayed = held.then(() => { beforeRawBytes(); sent = true; })`: a promise runs
                // on its own, whether or not anyone still awaits it.
                let (held, sent) = (Arc::clone(&held_c), Arc::clone(&sent_c));
                let task = tokio::spawn(async move {
                    held.notified().await;
                    before_raw_bytes()?;
                    sent.store(true, Ordering::SeqCst);
                    Ok(())
                });
                *delayed_c.lock().unwrap() = Some(task);
                async { std::future::pending::<Result<Value, McpDispatchError>>().await }
            }),
            ..HarnessOptions::default()
        },
    );
    run.gate.before_tool_call(tool_context(), None).await;
    let call = run.gate.execute(McpMutationExecuteInput { signal: Some(controller.clone()), ..exact_call() });
    tokio::pin!(call);
    tokio::select! {
        () = ready.notified() => {}
        _ = &mut call => panic!("the call settled before the request was prepared"),
    }
    controller.cancel();
    let result =
        tokio::time::timeout(std::time::Duration::from_secs(5), call).await.expect("the call settles on abort");
    assert!(result.is_err());
    assert_matches(&result, "cancelled before");
    held.notify_one();
    let delayed = delayed.lock().unwrap().take().unwrap();
    assert!(delayed.await.unwrap().is_err(), "the delayed send is refused");
    assert!(!sent.load(Ordering::SeqCst));
    assert_eq!(run.network_calls(), 0);
    assert_eq!(run.last_transition().as_deref(), Some("cancelled_before_dispatch"));
}

/// ts: post-dispatch transport failure and timeout seal unknown without retry
#[tokio::test]
async fn post_dispatch_transport_failure_and_timeout_seal_unknown_without_retry() {
    let failed = harness(
        published(),
        HarnessOptions {
            dispatch: dispatch_hook(|before_raw_bytes, _| async move {
                before_raw_bytes().map_err(|e| McpDispatchError::NotSent(McpToolCallNotSentError(e)))?;
                Err(McpDispatchError::Other("HTTP 401 after request bytes".to_owned()))
            }),
            ..HarnessOptions::default()
        },
    );
    failed.gate.before_tool_call(tool_context(), None).await;
    let result = failed.gate.execute(exact_call()).await;
    assert!(result.is_err());
    assert_matches(&result, "outcome is unknown");
    assert_eq!(failed.raw_calls(), 1);
    assert_eq!(failed.network_calls(), 1);
    assert_eq!(failed.last_transition().as_deref(), Some("unknown"));

    let timed_out = harness(
        published(),
        HarnessOptions {
            timeout_ms: Some(5),
            dispatch: dispatch_hook(|before_raw_bytes, _| async move {
                before_raw_bytes().map_err(|e| McpDispatchError::NotSent(McpToolCallNotSentError(e)))?;
                std::future::pending().await
            }),
            ..HarnessOptions::default()
        },
    );
    timed_out.gate.before_tool_call(tool_context(), None).await;
    let result = timed_out.gate.execute(exact_call()).await;
    assert!(result.is_err());
    assert_matches(&result, "outcome is unknown");
    assert_eq!(timed_out.raw_calls(), 1);
    assert_eq!(timed_out.last_transition().as_deref(), Some("unknown"));
}

/// ts: malformed and oversized post-dispatch responses become unknown
#[tokio::test]
async fn malformed_and_oversized_post_dispatch_responses_become_unknown() {
    let many_parts: Vec<Value> = (0..257).map(|_| json!({ "type": "text", "text": "x" })).collect();
    // main counts an answer without `isError` here too (subagent-mcp-mutation.test.ts:393,
    // subagent-mcp-mutation.ts:327-330); by the MCP specification it is a success, see below.
    for response in [
        json!({}),
        json!({ "isError": null, "content": [] }),
        json!({ "isError": "false", "content": [] }),
        json!({ "isError": false, "content": [{ "type": "text", "text": "x".repeat(256 * 1024) }] }),
        json!({ "isError": false, "content": many_parts }),
    ] {
        let run = harness(response, HarnessOptions::default());
        run.gate.before_tool_call(tool_context(), None).await;
        let result = run.gate.execute(exact_call()).await;
        assert!(result.is_err());
        assert_matches(&result, "outcome is unknown");
        assert_eq!(run.raw_calls(), 1);
        assert_eq!(run.last_transition().as_deref(), Some("unknown"));
    }
}

/// The MCP specification: a missing `isError` means false. main reports "unknown"
/// (`.orch/ELECTRON-DEFECTS.md`).
#[tokio::test]
async fn an_answer_without_is_error_is_a_finished_success() {
    let run = harness(json!({ "content": [{ "type": "text", "text": "sent" }] }), HarnessOptions::default());
    run.gate.before_tool_call(tool_context(), None).await;
    let result = run.gate.execute(exact_call()).await.unwrap();
    assert!(result.contains("sent"), "{result}");
    assert_eq!(run.raw_calls(), 1);
    assert_eq!(run.last_transition().as_deref(), Some("completed"));
}

/// ts: final fence, refreshed credential redaction, and schema drift fail closed
#[tokio::test]
async fn final_fence_refreshed_credential_redaction_and_schema_drift_fail_closed() {
    let unfenced = harness(
        published(),
        HarnessOptions {
            dispatch: dispatch_hook(|_, _| async { Ok(json!({ "isError": false, "content": [] })) }),
            ..HarnessOptions::default()
        },
    );
    unfenced.gate.before_tool_call(tool_context(), None).await;
    let result = unfenced.gate.execute(exact_call()).await;
    assert!(result.is_err());
    assert_matches(&result, "outcome is unknown");
    assert_eq!(unfenced.network_calls(), 0);
    assert_eq!(unfenced.last_transition().as_deref(), Some("unknown"));

    let refreshed_credential = harness(
        published(),
        HarnessOptions {
            redact: Some(Arc::new(|text: &str, session| {
                if session >= 2 { text.replacen("release", "[REDACTED]", 1) } else { text.to_owned() }
            })),
            ..HarnessOptions::default()
        },
    );
    let refreshed_result = refreshed_credential.gate.before_tool_call(tool_context(), None).await;
    assert_eq!(refreshed_result.map(|block| block.block), Some(true));
    assert_eq!(refreshed_credential.raw_calls(), 0);
    assert_eq!(refreshed_credential.last_transition().as_deref(), Some("cancelled_before_dispatch"));

    let drifted = harness(
        published(),
        HarnessOptions {
            inspect: Some(Arc::new(|_session, count| {
                if count == 3 {
                    SubagentMcpMutationInspectionV2 { schema_hash: "c".repeat(64), ..inspection() }
                } else {
                    inspection()
                }
            })),
            ..HarnessOptions::default()
        },
    );
    drifted.gate.before_tool_call(tool_context(), None).await;
    let result = drifted.gate.execute(exact_call()).await;
    assert!(result.is_err());
    assert_matches(&result, "cancelled before");
    assert_eq!(drifted.raw_calls(), 0);
}

/// ts: terminal persistence failure and shutdown preserve unknown or cancellation
#[tokio::test]
async fn terminal_persistence_failure_and_shutdown_preserve_unknown_or_cancellation() {
    let terminal_failure =
        harness(published(), HarnessOptions { fail_journal: Some("completed"), ..HarnessOptions::default() });
    terminal_failure.gate.before_tool_call(tool_context(), None).await;
    let result = terminal_failure.gate.execute(exact_call()).await;
    assert!(result.is_err());
    assert_matches(&result, "outcome is unknown");
    assert_eq!(terminal_failure.raw_calls(), 1);
    assert_eq!(terminal_failure.last_two(), ["completed", "unknown"]);

    let shutting_down = harness(published(), HarnessOptions::default());
    shutting_down.gate.before_tool_call(tool_context(), None).await;
    shutting_down.gate.shutdown().await;
    assert_eq!(shutting_down.raw_calls(), 0);
    assert_eq!(shutting_down.last_transition().as_deref(), Some("cancelled_before_dispatch"));
}

/// ts: exact prior-unknown lookup changes the fresh approval copy without automatic dispatch
#[tokio::test]
async fn exact_prior_unknown_lookup_changes_the_fresh_approval_copy_without_automatic_dispatch() {
    let run = harness(published(), HarnessOptions { prior_unknown: true, ..HarnessOptions::default() });
    assert_eq!(run.gate.before_tool_call(tool_context(), None).await, None);
    let details = run.approval_prompts.lock().unwrap().first().map(|prompt| prompt.details.clone()).unwrap();
    assert_eq!(details.kind, "subagent-mcp-mutation");
    assert!(details.prior_unknown_effect);
    assert_eq!(run.raw_calls(), 0);
    assert_eq!(run.transitions(), ["prepared", "authorized"]);
    run.gate.shutdown().await;
    assert_eq!(run.last_transition().as_deref(), Some("cancelled_before_dispatch"));
}

/// ts: wrong alias, expiry, and replay never gain a second dispatch
#[tokio::test]
async fn wrong_alias_expiry_and_replay_never_gain_a_second_dispatch() {
    let aliased = harness(published(), HarnessOptions::default());
    aliased.gate.before_tool_call(tool_context(), None).await;
    let result = aliased
        .gate
        .execute(McpMutationExecuteInput { tool_name: "docs__other_alias".to_owned(), ..exact_call() })
        .await;
    assert!(result.is_err());
    assert_matches(&result, "no live one-shot approval");
    assert_eq!(aliased.raw_calls(), 0);

    let expired = harness(published(), HarnessOptions::default());
    expired.gate.before_tool_call(tool_context(), None).await;
    expired.advance_to(10_000);
    let result = expired.gate.execute(exact_call()).await;
    assert!(result.is_err());
    assert_matches(&result, "cancelled before");
    assert_eq!(expired.raw_calls(), 0);

    let replayed = harness(published(), HarnessOptions::default());
    replayed.gate.before_tool_call(tool_context(), None).await;
    let _first = replayed.gate.execute(exact_call()).await;
    let result = replayed.gate.execute(exact_call()).await;
    assert!(result.is_err());
    assert_matches(&result, "no live one-shot approval");
    assert_eq!(replayed.raw_calls(), 1);
}

/// ts: the production mutation host refuses a tool hidden after approval before connecting
#[tokio::test]
async fn the_production_mutation_host_refuses_a_tool_hidden_after_approval_before_connecting() {
    let connections = Arc::new(AtomicUsize::new(0));
    struct HiddenToolReadHost {
        hidden_tool: String,
        connections: Arc<AtomicUsize>,
    }
    #[async_trait]
    impl SubagentMcpReadHost for HiddenToolReadHost {
        async fn resolve_server(
            &self,
            server_id: &str,
            _signal: &CancellationToken,
        ) -> Result<Option<McpServer>, String> {
            Ok(Some(McpServer {
                id: server_id.to_owned(),
                name: "Docs".to_owned(),
                enabled: true,
                transport: McpTransport::Http,
                url: Some("https://example.test/mcp".to_owned()),
                hidden_tools: vec![self.hidden_tool.clone()],
                ..McpServer::default()
            }))
        }

        async fn with_client_boxed(
            &self,
            _server: &McpServer,
            _signal: &CancellationToken,
            _operation: Box<
                dyn FnOnce(
                        Arc<dyn SubagentMcpClientPort>,
                    ) -> std::pin::Pin<
                        Box<
                            dyn std::future::Future<
                                    Output = Result<Box<dyn std::any::Any + Send>, SubagentMcpReadError>,
                                > + Send,
                        >,
                    > + Send,
            >,
        ) -> Result<Box<dyn std::any::Any + Send>, SubagentMcpReadError> {
            self.connections.fetch_add(1, Ordering::SeqCst);
            Err(SubagentMcpReadError::new(SubagentMcpReadErrorCode::CallFailed, "unexpected connection"))
        }
    }

    let b = binding();
    let read_host =
        Arc::new(HiddenToolReadHost { hidden_tool: b.tool.tool_name.clone(), connections: Arc::clone(&connections) });
    let host = create_subagent_mcp_mutation_host(read_host);
    let err = match host.open_fresh_session(&b, &CancellationToken::new()).await {
        Ok(_) => panic!("expected hidden tool to be refused before connecting"),
        Err(err) => err,
    };
    assert!(err.contains("mutation binding changed"), "unexpected error: {err}");
    assert_eq!(connections.load(Ordering::SeqCst), 0);
}
