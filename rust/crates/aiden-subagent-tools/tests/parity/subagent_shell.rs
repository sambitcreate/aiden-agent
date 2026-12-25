//! port-of: main/services/subagents/subagent-shell.test.ts
//!
//! Like the TS file, these drive the production `SubagentShellBrokerV2` with the TS harness's
//! journal, approval prompt and shell helper (`runShell` is the true process boundary).

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_json::json;
use aiden_subagent_tools::abort::CancellationReasonExt;
use aiden_subagent_tools::file_mutation::workspace_write::{
    WorkspaceOperationRegistry, WorkspacePermission, WorkspaceRecord, subagent_workspace_revision_v2,
};
use aiden_subagent_tools::mcp::mutation::SubagentMcpMutationJournalV2;
use aiden_subagent_tools::shell::broker::{
    ShellApprovalDetails, ShellBeforeToolCallBlock, ShellBeforeToolCallContext, ShellExecuteInput,
    ShellToolExecutionResult, SubagentShellBrokerV2, SubagentShellBrokerV2Input, SubagentShellProfile,
    create_subagent_shell_tool, subagent_shell_profile,
};
use aiden_subagent_tools::shell::runner_io::{RunSubagentShellInput, SubagentShellOutcome, SubagentShellResult};
use aiden_subagents::approval_v2::SubagentApprovalLedgerV2;
use aiden_subagents::authority_v2::{SubagentAuthorityV2, SubagentBudgetV2, SubagentCapabilitySetV2};
use aiden_subagents::effect_v2::{
    DurableSubagentEffectOwnerV2, FinishDurableSubagentEffectV2Input, McpToolCallNotSentError,
    PrepareDurableSubagentEffectV2Input,
};
use aiden_subagents::safe_text::is_safe_subagent_identifier;
use aiden_subagents::wire::{SubagentContextModeV2, SubagentExecutionModeV2};
use async_trait::async_trait;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

const SHELL_COMMAND: &str = "printf 'one'\nprintf 'two'";

/// A TS `new Promise((resolve) => { open = resolve; })`: opened once, awaited by anyone.
#[derive(Clone)]
struct Gate(watch::Sender<bool>);

impl Gate {
    fn new() -> Self {
        Self(watch::channel(false).0)
    }
    fn open(&self) {
        self.0.send_replace(true);
    }
    async fn wait(&self) {
        let mut rx = self.0.subscribe();
        let _ = rx.wait_for(|opened| *opened).await;
    }
}

async fn wait_gate(gate: Option<&Gate>) {
    if let Some(gate) = gate {
        gate.wait().await;
    }
}

/// `fixture(t)`: a real, canonical temporary workspace folder.
struct Fixture {
    _dir: tempfile::TempDir,
    workspace: Arc<Mutex<WorkspaceRecord>>,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let folder_path = std::fs::canonicalize(dir.path()).unwrap().to_string_lossy().into_owned();
    Fixture {
        _dir: dir,
        workspace: Arc::new(Mutex::new(WorkspaceRecord {
            id: "workspace-shell".to_owned(),
            name: "Shell Workspace".to_owned(),
            folder_path: Some(folder_path),
            permission: WorkspacePermission::Ask,
            managed_worktree: None,
            updated_at: 2,
        })),
    }
}

impl Fixture {
    fn set_permission(&self, permission: WorkspacePermission) {
        self.workspace.lock().unwrap().permission = permission;
    }
    fn folder(&self) -> String {
        self.workspace.lock().unwrap().folder_path.clone().unwrap()
    }
}

fn authority(workspace: &WorkspaceRecord) -> SubagentAuthorityV2 {
    SubagentAuthorityV2 {
        version: 2,
        grant_id: "grant-shell".to_owned(),
        tree_root_id: "tree-shell".to_owned(),
        run_id: "run-shell".to_owned(),
        parent_run_id: None,
        depth: 1,
        authority_revision: 1,
        generation_id: "generation-shell".to_owned(),
        chat_id: "chat-shell".to_owned(),
        workspace_id: workspace.id.clone(),
        workspace_revision: subagent_workspace_revision_v2(workspace),
        owner_document_id: "document-shell".to_owned(),
        provider_fingerprint: "provider-shell".to_owned(),
        model_fingerprint: "model-shell".to_owned(),
        context_revision: "context-shell".to_owned(),
        execution: SubagentExecutionModeV2::Foreground,
        context: SubagentContextModeV2::Fresh,
        thinking_level: "medium".to_owned(),
        capabilities: SubagentCapabilitySetV2 {
            workspace_read: true,
            workspace_write: false,
            shell: true,
            web: false,
            delegation: false,
            mcp: Vec::new(),
        },
        budgets: SubagentBudgetV2 {
            deadline_ms: 60_000,
            max_turns: 4,
            max_tool_calls: 4,
            max_output_chars: 40_000,
            max_tokens: 4_000,
            max_launches: 1,
            max_depth: 1,
            max_active: 1,
            max_queued: 1,
            max_network_operations: 1,
        },
        expires_at: 61_000,
    }
}

fn call(command: &str, id: &str) -> ShellBeforeToolCallContext {
    ShellBeforeToolCallContext {
        tool_call_id: id.to_owned(),
        tool_name: "run_command".to_owned(),
        arguments: json!({ "command": command }),
    }
}

fn effect(id: &str, signal: Option<CancellationToken>) -> ShellExecuteInput {
    ShellExecuteInput {
        tool_call_id: id.to_owned(),
        tool_name: "run_command".to_owned(),
        arguments: json!({ "command": SHELL_COMMAND }),
        signal,
    }
}

/// What the harness's callbacks may reach: TS closes over `stopped`, `clock` and friends.
struct Controls {
    run_control: CancellationToken,
    current: Arc<Mutex<Option<SubagentAuthorityV2>>>,
    ledger: Arc<Mutex<SubagentApprovalLedgerV2>>,
    clock: Arc<AtomicI64>,
    run_id: String,
}

impl Controls {
    /// What Stop does: abort the run, then revoke its authority and approvals.
    fn stop_run(&self) {
        self.run_control.cancel_with_reason("Subagent run stopped by its owner.");
        *self.current.lock().unwrap() = None;
        self.ledger.lock().unwrap().cancel_run(&self.run_id);
    }
}

type Hook = Arc<dyn Fn(&Controls) + Send + Sync>;

fn hook(f: impl Fn(&Controls) + Send + Sync + 'static) -> Option<Hook> {
    Some(Arc::new(f))
}

/// A UUID that makes no safe identifier: part of it could hide encoded text.
const REFUSED_UUID: &str = "00000000-0000-4000-8000-00000000001f";

/// TS `harness(workspace, options)`.
#[derive(Default, Clone)]
struct Options {
    allow: Option<bool>,
    outcome: Option<SubagentShellOutcome>,
    exit_code: Option<u32>,
    long_output: bool,
    wait_for_abort: bool,
    helper_exit: Option<Gate>,
    dispatch_journal: Option<Gate>,
    finish_journal: Option<Gate>,
    authorize_journal: Option<Gate>,
    on_authorize: Option<Hook>,
    cancel_journal: Option<Gate>,
    on_cancel: Option<Hook>,
    approval_waits_for_abort: bool,
    on_approval_request: Option<Hook>,
    on_run_shell_start: Option<Hook>,
    on_dispatch_started: Option<Hook>,
    on_authorized_workspace_read: Option<Hook>,
    implementer_run_grant: bool,
    parent_permission: Option<WorkspacePermission>,
    refused_uuid_first: bool,
}

struct Journal {
    transitions: Arc<Mutex<Vec<String>>>,
    options: Options,
    controls: Arc<Controls>,
}

fn fire(hook: Option<&Hook>, controls: &Controls) {
    if let Some(hook) = hook {
        hook(controls);
    }
}

#[async_trait]
impl SubagentMcpMutationJournalV2 for Journal {
    async fn prepare_effect(&self, input: PrepareDurableSubagentEffectV2Input) -> Result<(), String> {
        // `SubagentRunStoreV2::prepare_effect` refuses such an input.
        if !is_safe_subagent_identifier(&input.effect_id) {
            return Err("Invalid durable subagent V2 effect preparation.".to_owned());
        }
        self.transitions.lock().unwrap().push("prepared".to_owned());
        Ok(())
    }
    async fn authorize_effect(&self, _: DurableSubagentEffectOwnerV2) -> Result<(), String> {
        fire(self.options.on_authorize.as_ref(), &self.controls);
        wait_gate(self.options.authorize_journal.as_ref()).await;
        self.transitions.lock().unwrap().push("authorized".to_owned());
        Ok(())
    }
    async fn mark_effect_dispatch_started(&self, _: DurableSubagentEffectOwnerV2) -> Result<(), String> {
        wait_gate(self.options.dispatch_journal.as_ref()).await;
        self.transitions.lock().unwrap().push("dispatch_started".to_owned());
        fire(self.options.on_dispatch_started.as_ref(), &self.controls);
        Ok(())
    }
    async fn cancel_effect_before_dispatch(
        &self,
        _: DurableSubagentEffectOwnerV2,
        _: Option<&McpToolCallNotSentError>,
    ) -> Result<(), String> {
        fire(self.options.on_cancel.as_ref(), &self.controls);
        wait_gate(self.options.cancel_journal.as_ref()).await;
        self.transitions.lock().unwrap().push("cancelled_before_dispatch".to_owned());
        Ok(())
    }
    async fn finish_effect(&self, input: FinishDurableSubagentEffectV2Input) -> Result<(), String> {
        wait_gate(self.options.finish_journal.as_ref()).await;
        let state = aiden_json::to_value(&input.state).unwrap();
        self.transitions.lock().unwrap().push(state.as_str().unwrap().to_owned());
        Ok(())
    }
}

struct Run {
    gate: Arc<SubagentShellBrokerV2>,
    registry: Arc<WorkspaceOperationRegistry>,
    transitions: Arc<Mutex<Vec<String>>>,
    prompts: Arc<Mutex<Vec<ShellApprovalDetails>>>,
    raw_calls: Arc<AtomicUsize>,
    controls: Arc<Controls>,
}

impl Run {
    fn raw_calls(&self) -> usize {
        self.raw_calls.load(Ordering::SeqCst)
    }
    fn transitions(&self) -> Vec<String> {
        self.transitions.lock().unwrap().clone()
    }
    fn last_transition(&self) -> Option<String> {
        self.transitions.lock().unwrap().last().cloned()
    }
    fn cancellations(&self) -> usize {
        self.transitions.lock().unwrap().iter().filter(|state| *state == "cancelled_before_dispatch").count()
    }
    fn revoke(&self) {
        *self.controls.current.lock().unwrap() = None;
    }
    async fn dispatch(&self) -> Result<ShellToolExecutionResult, String> {
        self.gate.execute(effect("call-shell", Some(CancellationToken::new()))).await
    }
}

fn harness(fx: &Fixture, options: Options) -> Run {
    let workspace = fx.workspace.lock().unwrap().clone();
    let granted = authority(&workspace);
    let registry = Arc::new(WorkspaceOperationRegistry::new());
    let transitions: Arc<Mutex<Vec<String>>> = Arc::default();
    let prompts: Arc<Mutex<Vec<ShellApprovalDetails>>> = Arc::default();
    let raw_calls = Arc::new(AtomicUsize::new(0));
    let allocated = Arc::new(AtomicUsize::new(0));
    let allocated_ledger = Arc::clone(&allocated);
    let controls = Arc::new(Controls {
        run_control: CancellationToken::new(),
        current: Arc::new(Mutex::new(Some(granted.clone()))),
        ledger: Arc::new(Mutex::new(SubagentApprovalLedgerV2::with_hooks(
            Arc::new(|| 1_000),
            Arc::new(move || format!("approval-shell-{}", allocated_ledger.fetch_add(1, Ordering::SeqCst) + 1)),
        ))),
        clock: Arc::new(AtomicI64::new(1_000)),
        run_id: granted.run_id.clone(),
    });
    let journal = Arc::new(Journal {
        transitions: Arc::clone(&transitions),
        options: options.clone(),
        controls: Arc::clone(&controls),
    });

    let current = Arc::clone(&controls.current);
    let live_workspace = Arc::clone(&fx.workspace);
    let read_transitions = Arc::clone(&transitions);
    let read_options = options.clone();
    let read_controls = Arc::clone(&controls);
    let approval_prompts = Arc::clone(&prompts);
    let approval_options = options.clone();
    let approval_controls = Arc::clone(&controls);
    let shell_calls = Arc::clone(&raw_calls);
    let shell_options = options.clone();
    let shell_controls = Arc::clone(&controls);
    let shell_folder = fx.folder();
    let clock = Arc::clone(&controls.clock);
    let refused_uuid_first = AtomicBool::new(options.refused_uuid_first);
    let gate = SubagentShellBrokerV2::new(SubagentShellBrokerV2Input {
        authority: granted.clone(),
        child_id: "child-shell".to_owned(),
        child_label: "Host command".to_owned(),
        parent_permission: Some(options.parent_permission.unwrap_or(workspace.permission)),
        workspace_root: workspace.folder_path.clone().unwrap(),
        workspace,
        ledger: Arc::clone(&controls.ledger),
        journal,
        current_authority: Arc::new(move |_| current.lock().unwrap().clone()),
        current_workspace: Arc::new(move |_| {
            if read_transitions.lock().unwrap().iter().any(|state| state == "authorized") {
                fire(read_options.on_authorized_workspace_read.as_ref(), &read_controls);
            }
            let workspace = live_workspace.lock().unwrap().clone();
            Box::pin(async move { Some(workspace) })
        }),
        validate_workspace: Arc::new(|_| Box::pin(async { Ok(()) })),
        request_approval: Arc::new(move |prompt, signal, _| {
            approval_prompts.lock().unwrap().push(prompt.details);
            fire(approval_options.on_approval_request.as_ref(), &approval_controls);
            let waits = approval_options.approval_waits_for_abort;
            let allow = approval_options.allow != Some(false);
            Box::pin(async move {
                if waits {
                    signal.cancelled().await;
                    return Ok(false);
                }
                Ok(allow)
            })
        }),
        run_shell: Some(Arc::new(move |request: RunSubagentShellInput| {
            shell_calls.fetch_add(1, Ordering::SeqCst);
            fire(shell_options.on_run_shell_start.as_ref(), &shell_controls);
            assert_eq!(request.command, SHELL_COMMAND);
            assert_eq!(request.workspace_root.path, shell_folder);
            let options = shell_options.clone();
            Box::pin(async move {
                if options.wait_for_abort {
                    request.signal.cancelled().await;
                    wait_gate(options.helper_exit.as_ref()).await;
                    return Ok(SubagentShellResult {
                        outcome: SubagentShellOutcome::Cancelled,
                        exit_code: None,
                        signal: None,
                        cleanup_confirmed: true,
                        stdout: String::new(),
                        stderr: String::new(),
                    });
                }
                Ok(match options.outcome {
                    Some(SubagentShellOutcome::CleanupUnconfirmed) => SubagentShellResult {
                        outcome: SubagentShellOutcome::CleanupUnconfirmed,
                        exit_code: None,
                        signal: None,
                        cleanup_confirmed: false,
                        stdout: "partial".to_owned(),
                        stderr: String::new(),
                    },
                    outcome => SubagentShellResult {
                        outcome: outcome.unwrap_or(SubagentShellOutcome::Exited),
                        exit_code: matches!(outcome, None | Some(SubagentShellOutcome::Exited))
                            .then(|| options.exit_code.unwrap_or(0)),
                        signal: None,
                        cleanup_confirmed: true,
                        stdout: if options.long_output {
                            format!("HEAD{}TAIL", "x".repeat(30_000))
                        } else {
                            "one two".to_owned()
                        },
                        stderr: "warning".to_owned(),
                    },
                })
            }) as Pin<Box<dyn Future<Output = _> + Send>>
        })),
        binary: None,
        run_signal: Some(controls.run_control.clone()),
        implementer_run_grant: options.implementer_run_grant,
        pre_granted_run_grant: None,
        registry: Some(Arc::clone(&registry)),
        now: Some(Arc::new(move || clock.load(Ordering::SeqCst))),
        random_uuid: Some(Arc::new(move || {
            if refused_uuid_first.swap(false, Ordering::SeqCst) {
                return REFUSED_UUID.to_owned();
            }
            format!("shell-effect-{}", allocated.fetch_add(1, Ordering::SeqCst) + 1)
        })),
        platform: None,
    })
    .unwrap();
    Run { gate: Arc::new(gate), registry, transitions, prompts, raw_calls, controls }
}

/// `setImmediate`: let every task that can make progress do so.
async fn settle() {
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
    tokio::time::sleep(Duration::from_millis(20)).await;
}

/// Polls a future once, as a JS call runs synchronously up to its first `await`.
async fn poll_once<F: Future>(future: Pin<&mut F>) {
    let mut future = Some(future);
    std::future::poll_fn(|cx| {
        if let Some(future) = future.take() {
            let _ = future.poll(cx);
        }
        std::task::Poll::Ready(())
    })
    .await;
}

fn is_subagent_shell_approval_details(details: &ShellApprovalDetails) -> bool {
    matches!(details, ShellApprovalDetails::Exact(exact) if exact.kind == "subagent-shell")
}

/// ts: shell tool is exact and inert until the main-owned broker wraps it
#[test]
fn shell_tool_is_exact_and_inert_until_the_main_owned_broker_wraps_it() {
    // Rust's descriptor has no `execute` at all (inert by construction); its binding is the name.
    let created = create_subagent_shell_tool(false);
    assert_eq!(created.name, "run_command");
    assert!(created.description.contains("full host-user authority"));
}

/// ts: shell approvals identify the platform-correct native interpreter
#[test]
fn shell_approvals_identify_the_platform_correct_native_interpreter() {
    assert_eq!(
        subagent_shell_profile(Some("darwin")),
        SubagentShellProfile { executable: "/bin/zsh", arguments: &["-f", "-c"], display: "/bin/zsh -f -c" }
    );
    assert_eq!(
        subagent_shell_profile(Some("linux")),
        SubagentShellProfile { executable: "/bin/sh", arguments: &["-c"], display: "/bin/sh -c" }
    );
}

/// ts: exact multiline approval is durable before one helper dispatch
#[tokio::test]
async fn exact_multiline_approval_is_durable_before_one_helper_dispatch() {
    let fx = fixture();
    let run = harness(&fx, Options::default());
    assert_eq!(run.gate.before_tool_call(call(SHELL_COMMAND, "call-shell"), None).await, None);
    assert_eq!(run.raw_calls(), 0);
    assert!(is_subagent_shell_approval_details(&run.prompts.lock().unwrap()[0]));
    let result = run.gate.execute(effect("call-shell", None)).await.unwrap();
    assert_eq!(run.raw_calls(), 1);
    assert!(result.text.contains("Untrusted stdout"), "{}", result.text);
    assert_eq!(run.transitions(), ["prepared", "authorized", "dispatch_started", "completed"]);
}

/// Not in main (`subagent-shell.ts:429` takes any UUID): the command would be refused before its card.
#[tokio::test]
async fn a_random_id_that_the_journal_refuses_is_replaced_before_the_card() {
    let fx = fixture();
    let run = harness(&fx, Options { refused_uuid_first: true, ..Options::default() });
    assert_eq!(run.gate.before_tool_call(call(SHELL_COMMAND, "call-shell"), None).await, None);
    assert_eq!(run.prompts.lock().unwrap().len(), 1);
    run.dispatch().await.unwrap();
    assert_eq!(run.raw_calls(), 1);
}

/// ts: implementer Ask grants shell once for two commands and Full requires no card
#[tokio::test]
async fn implementer_ask_grants_shell_once_for_two_commands_and_full_requires_no_card() {
    for permission in [WorkspacePermission::Ask, WorkspacePermission::Full] {
        let fx = fixture();
        fx.set_permission(permission);
        let run = harness(&fx, Options { implementer_run_grant: true, ..Options::default() });
        for id in ["call-shell-1", "call-shell-2"] {
            assert_eq!(run.gate.before_tool_call(call(SHELL_COMMAND, id), None).await, None);
            run.gate.execute(effect(id, None)).await.unwrap();
        }
        assert_eq!(run.raw_calls(), 2);
        let prompts = run.prompts.lock().unwrap().clone();
        assert_eq!(prompts.len(), if permission == WorkspacePermission::Ask { 1 } else { 0 });
        if permission == WorkspacePermission::Ask {
            let ShellApprovalDetails::RunGrant(grant) = &prompts[0] else {
                panic!("expected run-grant approval details, got {:?}", prompts[0]);
            };
            assert_eq!(grant.kind, "subagent-run-grant");
            assert_eq!(grant.lane, "shell");
        }
        run.gate.shutdown().await;
    }
}

/// ts: stored Full shell authority uses Ask when the active turn is narrowed
#[tokio::test]
async fn stored_full_shell_authority_uses_ask_when_the_active_turn_is_narrowed() {
    let fx = fixture();
    fx.set_permission(WorkspacePermission::Full);
    let run = harness(
        &fx,
        Options {
            implementer_run_grant: true,
            parent_permission: Some(WorkspacePermission::Ask),
            ..Options::default()
        },
    );
    assert_eq!(run.gate.before_tool_call(call(SHELL_COMMAND, "call-shell"), None).await, None);
    run.gate.execute(effect("call-shell", None)).await.unwrap();
    assert_eq!(run.prompts.lock().unwrap().len(), 1);
    run.gate.shutdown().await;
}

/// ts: denial, hostile controls, authority drift, and replay never spawn
#[tokio::test]
async fn denial_hostile_controls_authority_drift_and_replay_never_spawn() {
    let fx = fixture();
    let denied = harness(&fx, Options { allow: Some(false), ..Options::default() });
    assert_eq!(
        denied.gate.before_tool_call(call(SHELL_COMMAND, "call-shell"), None).await,
        Some(ShellBeforeToolCallBlock { block: true, reason: "The user denied this shell call.".to_owned() })
    );
    assert_eq!(denied.raw_calls(), 0);
    for command in ["", "echo\0bad", "echo\rbad", "echo\u{1b}bad", "echo\u{202e}bad"] {
        let hostile = harness(&fx, Options::default());
        assert_eq!(hostile.gate.before_tool_call(call(command, "call-shell"), None).await.map(|b| b.block), Some(true));
        assert_eq!(hostile.raw_calls(), 0);
    }
    let drift = harness(&fx, Options::default());
    assert_eq!(drift.gate.before_tool_call(call(SHELL_COMMAND, "call-shell"), None).await, None);
    drift.revoke();
    assert!(drift.gate.execute(effect("call-shell", None)).await.is_err());
    assert_eq!(drift.raw_calls(), 0);
}

/// ts: cleanup-unconfirmed is durable unknown and never retries
#[tokio::test]
async fn cleanup_unconfirmed_is_durable_unknown_and_never_retries() {
    let fx = fixture();
    let run = harness(&fx, Options { outcome: Some(SubagentShellOutcome::CleanupUnconfirmed), ..Options::default() });
    run.gate.before_tool_call(call(SHELL_COMMAND, "call-shell"), None).await;
    let result = run.gate.execute(effect("call-shell", None)).await.unwrap();
    assert!(result.text.contains("Cleanup confirmed: no"), "{}", result.text);
    assert!(result.is_error, "unconfirmed cleanup must not look successful to Pi");
    assert_eq!(run.raw_calls(), 1);
    assert_eq!(run.last_transition().as_deref(), Some("unknown"));
    let replay = run.gate.execute(effect("call-shell", None)).await.unwrap_err();
    assert!(replay.contains("no live one-shot"), "{replay}");
    assert_eq!(run.raw_calls(), 1);
}

/// ts: shell result error flags agree with durable exit and termination outcomes without replay
#[tokio::test]
async fn shell_result_error_flags_agree_with_durable_exit_and_termination_outcomes_without_replay() {
    for (outcome, exit_code, expected_state, expected_error) in [
        (SubagentShellOutcome::Exited, Some(0), "completed", false),
        (SubagentShellOutcome::Exited, Some(7), "remote_error", true),
        (SubagentShellOutcome::TimedOut, None, "remote_error", true),
        (SubagentShellOutcome::OutputLimit, None, "remote_error", true),
    ] {
        let fx = fixture();
        let run = harness(&fx, Options { outcome: Some(outcome), exit_code, ..Options::default() });
        run.gate.before_tool_call(call(SHELL_COMMAND, "call-shell"), None).await;
        let result = run.gate.execute(effect("call-shell", None)).await.unwrap();
        assert_eq!(result.is_error, expected_error, "{}/{exit_code:?}", outcome.as_str());
        assert_eq!(run.transitions(), ["prepared", "authorized", "dispatch_started", expected_state]);
        assert!(result.text.contains(&format!("Shell outcome: {}", outcome.as_str())), "{}", result.text);
        if let Some(code) = exit_code {
            assert!(result.text.contains(&format!("Exit code: {code}")), "{}", result.text);
        }
        assert_eq!(run.raw_calls(), 1);
        let replay = run.gate.execute(effect("call-shell", None)).await.unwrap_err();
        assert!(replay.contains("no live one-shot"), "{replay}");
        assert_eq!(run.raw_calls(), 1);
        run.gate.shutdown().await;
    }
}

/// ts: workspace drift blocks dispatch and bounded output preserves head and tail
#[tokio::test]
async fn workspace_drift_blocks_dispatch_and_bounded_output_preserves_head_and_tail() {
    let fx = fixture();
    let drift = harness(&fx, Options::default());
    drift.gate.before_tool_call(call(SHELL_COMMAND, "call-shell"), None).await;
    fx.workspace.lock().unwrap().updated_at += 1;
    assert!(drift.gate.execute(effect("call-shell", None)).await.is_err());
    assert_eq!(drift.raw_calls(), 0);

    let stable = fixture();
    let bounded = harness(&stable, Options { long_output: true, ..Options::default() });
    bounded.gate.before_tool_call(call(SHELL_COMMAND, "call-shell"), None).await;
    let text = bounded.gate.execute(effect("call-shell", None)).await.unwrap().text;
    assert!(text.encode_utf16().count() <= 20_000);
    assert!(text.contains("HEAD"));
    assert!(text.contains("TAIL"));
    assert!(text.contains("output truncated"));
}

/// ts: in-flight cancellation stops the helper path and throws the original abort
#[tokio::test]
async fn in_flight_cancellation_stops_the_helper_path_and_throws_the_original_abort() {
    let fx = fixture();
    let started = Gate::new();
    let mark_started = started.clone();
    let run = harness(
        &fx,
        Options { wait_for_abort: true, on_run_shell_start: hook(move |_| mark_started.open()), ..Options::default() },
    );
    run.gate.before_tool_call(call(SHELL_COMMAND, "call-shell"), None).await;
    let controller = CancellationToken::new();
    let gate = Arc::clone(&run.gate);
    let pending = tokio::spawn({
        let signal = controller.clone();
        async move { gate.execute(effect("call-shell", Some(signal))).await }
    });
    let reason = "original caller abort";
    started.wait().await;
    controller.cancel_with_reason(reason);
    assert_eq!(pending.await.unwrap(), Err(reason.to_owned()));
    assert_eq!(run.raw_calls(), 1);
    assert_eq!(run.last_transition().as_deref(), Some("remote_error"));
}

/// ts: shutdown reports stopped only after a dispatched helper exits and its outcome is durable
#[tokio::test]
async fn shutdown_reports_stopped_only_after_a_dispatched_helper_exits_and_its_outcome_is_durable() {
    let fx = fixture();
    let started = Gate::new();
    let helper_started = started.clone();
    let helper_exits = Gate::new();
    let journal_saves = Gate::new();
    let run = harness(
        &fx,
        Options {
            wait_for_abort: true,
            on_run_shell_start: hook(move |_| helper_started.open()),
            helper_exit: Some(helper_exits.clone()),
            finish_journal: Some(journal_saves.clone()),
            ..Options::default()
        },
    );
    run.gate.before_tool_call(call(SHELL_COMMAND, "call-shell"), None).await;
    let gate = Arc::clone(&run.gate);
    let pending = tokio::spawn(async move { gate.execute(effect("call-shell", Some(CancellationToken::new()))).await });
    started.wait().await;

    let stopped = Arc::new(AtomicBool::new(false));
    let gate = Arc::clone(&run.gate);
    let shutdown = tokio::spawn({
        let stopped = Arc::clone(&stopped);
        async move {
            gate.shutdown().await;
            stopped.store(true, Ordering::SeqCst);
        }
    });
    settle().await;
    assert!(!stopped.load(Ordering::SeqCst), "the helper has not exited");

    helper_exits.open();
    settle().await;
    assert!(!stopped.load(Ordering::SeqCst), "the outcome has not been saved");

    journal_saves.open();
    shutdown.await.unwrap();
    let _ = pending.await.unwrap();
    assert_eq!(run.last_transition().as_deref(), Some("remote_error"));
}

/// ts: shutdown during authorization frees the workspace and leaves nothing to dispatch
#[tokio::test]
async fn shutdown_during_authorization_frees_the_workspace_and_leaves_nothing_to_dispatch() {
    let fx = fixture();
    let reached = Gate::new();
    let authorizing = reached.clone();
    let authorized = Gate::new();
    let run = harness(
        &fx,
        Options {
            on_authorize: hook(move |_| authorizing.open()),
            authorize_journal: Some(authorized.clone()),
            ..Options::default()
        },
    );
    let gate = Arc::clone(&run.gate);
    let preparing = tokio::spawn(async move { gate.before_tool_call(call(SHELL_COMMAND, "call-shell"), None).await });
    reached.wait().await;
    // `const shutdown = run.gate.shutdown()` runs synchronously up to its first await.
    let shutdown = run.gate.shutdown();
    tokio::pin!(shutdown);
    poll_once(shutdown.as_mut()).await;
    authorized.open();
    assert_eq!(preparing.await.unwrap().map(|b| b.block), Some(true));
    tokio::time::timeout(Duration::from_secs(5), shutdown).await.expect("shutdown settles");
    let workspace_id = fx.workspace.lock().unwrap().id.clone();
    tokio::time::timeout(Duration::from_secs(5), run.registry.cancel_and_settle(&workspace_id, None))
        .await
        .expect("the workspace is free")
        .unwrap();
    let replay = run.dispatch().await.unwrap_err();
    assert!(replay.contains("no live one-shot approval"), "{replay}");
    assert_eq!(run.raw_calls(), 0);
    assert_eq!(run.last_transition().as_deref(), Some("cancelled_before_dispatch"));
}

/// ts: shutdown ends a pending approval instead of waiting for an answer
#[tokio::test]
async fn shutdown_ends_a_pending_approval_instead_of_waiting_for_an_answer() {
    let fx = fixture();
    let reached = Gate::new();
    let asked = reached.clone();
    let run = harness(
        &fx,
        Options {
            approval_waits_for_abort: true,
            on_approval_request: hook(move |_| asked.open()),
            ..Options::default()
        },
    );
    let gate = Arc::clone(&run.gate);
    let preparing = tokio::spawn(async move { gate.before_tool_call(call(SHELL_COMMAND, "call-shell"), None).await });
    reached.wait().await;
    tokio::time::timeout(Duration::from_secs(5), run.gate.shutdown()).await.expect("shutdown settles");
    assert_eq!(preparing.await.unwrap().map(|b| b.block), Some(true));
    assert_eq!(run.raw_calls(), 0);
    assert_eq!(run.last_transition().as_deref(), Some("cancelled_before_dispatch"));
}

/// ts: an approved call cancelled by shutdown is cancelled once, even if it is dispatched during shutdown
#[tokio::test]
async fn an_approved_call_cancelled_by_shutdown_is_cancelled_once_even_if_it_is_dispatched_during_shutdown() {
    let fx = fixture();
    let reached = Gate::new();
    let cancelling = reached.clone();
    let cancelled = Gate::new();
    let run = harness(
        &fx,
        Options {
            on_cancel: hook(move |_| cancelling.open()),
            cancel_journal: Some(cancelled.clone()),
            ..Options::default()
        },
    );
    run.gate.before_tool_call(call(SHELL_COMMAND, "call-shell"), None).await;
    let gate = Arc::clone(&run.gate);
    let shutdown = tokio::spawn(async move { gate.shutdown().await });
    reached.wait().await;
    let replay = run.dispatch().await.unwrap_err();
    assert!(replay.contains("no live one-shot approval"), "{replay}");
    cancelled.open();
    shutdown.await.unwrap();
    assert_eq!(run.raw_calls(), 0);
    assert_eq!(run.cancellations(), 1);
}

/// ts: every shutdown caller waits for the same cancellation
#[tokio::test]
async fn every_shutdown_caller_waits_for_the_same_cancellation() {
    let fx = fixture();
    let reached = Gate::new();
    let cancelling = reached.clone();
    let cancelled = Gate::new();
    let run = harness(
        &fx,
        Options {
            on_cancel: hook(move |_| cancelling.open()),
            cancel_journal: Some(cancelled.clone()),
            ..Options::default()
        },
    );
    run.gate.before_tool_call(call(SHELL_COMMAND, "call-shell"), None).await;
    let gate = Arc::clone(&run.gate);
    let first = tokio::spawn(async move { gate.shutdown().await });
    reached.wait().await;
    let second_done = Arc::new(AtomicBool::new(false));
    let gate = Arc::clone(&run.gate);
    let second = tokio::spawn({
        let second_done = Arc::clone(&second_done);
        async move {
            gate.shutdown().await;
            second_done.store(true, Ordering::SeqCst);
        }
    });
    settle().await;
    assert!(!second_done.load(Ordering::SeqCst), "the cancellation has not been recorded");
    cancelled.open();
    first.await.unwrap();
    second.await.unwrap();
    assert_eq!(run.cancellations(), 1);
}

/// ts: a run stopped during the final workspace check never dispatches
#[tokio::test]
async fn a_run_stopped_during_the_final_workspace_check_never_dispatches() {
    let fx = fixture();
    let stopped =
        harness(&fx, Options { on_authorized_workspace_read: hook(Controls::stop_run), ..Options::default() });
    assert_eq!(stopped.gate.before_tool_call(call(SHELL_COMMAND, "call-shell"), None).await, None);
    assert!(stopped.gate.execute(effect("call-shell", None)).await.is_err());
    assert_eq!(stopped.raw_calls(), 0);
    assert!(!stopped.transitions().iter().any(|state| state == "dispatch_started"));
    assert_eq!(stopped.last_transition().as_deref(), Some("cancelled_before_dispatch"));
}

/// ts: a run stopped while dispatch is being journaled never reaches the helper
#[tokio::test]
async fn a_run_stopped_while_dispatch_is_being_journaled_never_reaches_the_helper() {
    let fx = fixture();
    let stopped = harness(&fx, Options { on_dispatch_started: hook(Controls::stop_run), ..Options::default() });
    assert_eq!(stopped.gate.before_tool_call(call(SHELL_COMMAND, "call-shell"), None).await, None);
    let error = stopped.gate.execute(effect("call-shell", None)).await.unwrap_err();
    assert!(error.contains("stopped by its owner"), "{error}");
    assert_eq!(stopped.raw_calls(), 0);
    assert_eq!(stopped.last_transition().as_deref(), Some("unknown"));
}

/// ts: an approval that expires while dispatch is being journaled never spawns
#[tokio::test]
async fn an_approval_that_expires_while_dispatch_is_being_journaled_never_spawns() {
    let fx = fixture();
    let expiring = harness(
        &fx,
        Options {
            on_dispatch_started: hook(|controls| controls.clock.store(1_000_000, Ordering::SeqCst)),
            ..Options::default()
        },
    );
    assert_eq!(expiring.gate.before_tool_call(call(SHELL_COMMAND, "call-shell"), None).await, None);
    assert!(expiring.gate.execute(effect("call-shell", None)).await.is_err());
    assert_eq!(expiring.raw_calls(), 0);
    assert_eq!(expiring.last_transition().as_deref(), Some("unknown"));
}

/// ts: a consumed shell approval cannot be replayed
#[tokio::test]
async fn a_consumed_shell_approval_cannot_be_replayed() {
    let fx = fixture();
    let once = harness(&fx, Options::default());
    assert_eq!(once.gate.before_tool_call(call(SHELL_COMMAND, "call-shell"), None).await, None);
    once.gate.execute(effect("call-shell", None)).await.unwrap();
    let replay = once.gate.execute(effect("call-shell", None)).await.unwrap_err();
    assert!(replay.contains("no live one-shot approval"), "{replay}");
    assert_eq!(once.raw_calls(), 1);
}

// rust-only: main searches the rest of the text for every escape sequence that has no end.
#[test]
fn escape_sequences_of_a_command_are_removed_in_linear_time() {
    use aiden_core::{Clock as _, SystemClock};
    use aiden_subagent_tools::shell::broker::normalize_subagent_model_text;

    let clock = SystemClock::new();
    let time = |bytes: usize| {
        let text = "\u{1b}]\u{1b}[m".repeat(bytes / 5);
        let best = (0..3).map(|_| {
            let started = clock.monotonic();
            normalize_subagent_model_text(&text);
            clock.monotonic().saturating_sub(started)
        });
        best.min().unwrap()
    };
    let (small, large) = (time(20_000), time(160_000));
    // Eight times the text; quadratic work would take 64 times as long.
    assert!(large < small * 24, "{small:?} then {large:?}");
    assert_eq!(normalize_subagent_model_text("a\u{1b}]0;title\u{7}b\u{1b}]0;title\u{1b}\\c"), "abc");
}
