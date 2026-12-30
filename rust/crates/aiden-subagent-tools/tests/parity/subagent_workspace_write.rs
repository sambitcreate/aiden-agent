//! port-of: main/services/subagents/subagent-workspace-write.test.ts
//!
//! Like the TS file, the broker cases drive the production `SubagentWorkspaceWriteApprovalBrokerV2`
//! (and its real native file-mutator helper) against a temporary workspace; the approval prompt and
//! the workspace/authority lookups are the host boundary. TS runs the broker cases on darwin only.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_approvals::gate::GateAccess;
use aiden_json::{Value, json};
use aiden_subagent_tools::file_mutation::core::SubagentFileMutationOperation;
use aiden_subagent_tools::file_mutation::workspace_write::{
    ManagedWorktreeInfo, SUBAGENT_WORKSPACE_WRITE_CHILD_LABEL_LIMIT, SUBAGENT_WORKSPACE_WRITE_PATH_LIMIT,
    SUBAGENT_WORKSPACE_WRITE_WORKSPACE_LABEL_LIMIT, SUBAGENT_WORKSPACE_WRITE_WORKTREE_LABEL_LIMIT,
    SubagentFileLineChanges, SubagentWorkspaceWriteApprovalBrokerV2, SubagentWorkspaceWriteApprovalBrokerV2Input,
    SubagentWorkspaceWriteApprovalDetails, SubagentWorkspaceWriteToolBindingV2, WorkspaceOperationRegistry,
    WorkspacePermission, WorkspaceRecord, WorkspaceWriteApprovalDescriptor, WorkspaceWriteApprovalDetails,
    WorkspaceWriteBeforeToolCallContext, WorkspaceWriteExecuteInput, WorkspaceWriteToolResult,
    create_subagent_workspace_write_tools, subagent_workspace_revision_v2,
};
use aiden_subagents::approval_v2::{SubagentApprovalLedgerV2, SubagentRunGrantV2};
use aiden_subagents::authority_v2::{SubagentAuthorityV2, SubagentBudgetV2, SubagentCapabilitySetV2};
use aiden_subagents::wire::{SubagentContextModeV2, SubagentExecutionModeV2};
use tokio::sync::{oneshot, watch};
use tokio_util::sync::CancellationToken;

/// A TS `new Promise((resolve) => { open = resolve; })`.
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
        let _ = self.0.subscribe().wait_for(|opened| *opened).await;
    }
}

/// `testWorkspace(t)`: a real temporary folder (TS uses the raw mkdtemp path; Rust canonicalizes
/// because the production root pin compares canonical paths, as `/var` is `/private/var` on macOS).
struct TestWorkspace {
    _dir: tempfile::TempDir,
    workspace: WorkspaceRecord,
}

fn test_workspace() -> TestWorkspace {
    let dir = tempfile::tempdir().unwrap();
    let folder_path = std::fs::canonicalize(dir.path()).unwrap().to_string_lossy().into_owned();
    TestWorkspace {
        _dir: dir,
        workspace: WorkspaceRecord {
            id: "workspace-write".to_owned(),
            name: "Workspace Write".to_owned(),
            folder_path: Some(folder_path),
            permission: WorkspacePermission::Ask,
            managed_worktree: None,
            updated_at: 2,
        },
    }
}

fn root(workspace: &WorkspaceRecord) -> String {
    workspace.folder_path.clone().unwrap()
}

fn read(workspace: &WorkspaceRecord, relative: &str) -> std::io::Result<String> {
    std::fs::read_to_string(std::path::Path::new(&root(workspace)).join(relative))
}

fn authority(workspace: &WorkspaceRecord) -> SubagentAuthorityV2 {
    SubagentAuthorityV2 {
        version: 2,
        grant_id: "grant-write".to_owned(),
        tree_root_id: "tree-write".to_owned(),
        run_id: "run-write".to_owned(),
        parent_run_id: None,
        depth: 1,
        authority_revision: 1,
        generation_id: "generation-write".to_owned(),
        chat_id: "chat-write".to_owned(),
        workspace_id: workspace.id.clone(),
        workspace_revision: subagent_workspace_revision_v2(workspace),
        owner_document_id: "document-write".to_owned(),
        provider_fingerprint: "provider-write".to_owned(),
        model_fingerprint: "model-write".to_owned(),
        context_revision: "context-write".to_owned(),
        execution: SubagentExecutionModeV2::Foreground,
        context: SubagentContextModeV2::Fresh,
        thinking_level: "medium".to_owned(),
        capabilities: SubagentCapabilitySetV2 {
            workspace_read: true,
            workspace_write: true,
            shell: false,
            web: false,
            delegation: false,
            mcp: Vec::new(),
        },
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
            max_network_operations: 1,
        },
        expires_at: 61_000,
    }
}

fn call(tool_name: &str, args: Value, id: &str) -> WorkspaceWriteBeforeToolCallContext {
    WorkspaceWriteBeforeToolCallContext { tool_call_id: id.to_owned(), tool_name: tool_name.to_owned(), args }
}

fn execute_input(tool_name: &str, args: Value, id: &str) -> WorkspaceWriteExecuteInput {
    WorkspaceWriteExecuteInput {
        tool_call_id: id.to_owned(),
        tool_name: tool_name.to_owned(),
        arguments: args,
        signal: None,
    }
}

type Approve = Arc<
    dyn Fn(
            WorkspaceWriteApprovalDescriptor,
            CancellationToken,
        ) -> Pin<Box<dyn Future<Output = Result<bool, String>> + Send>>
        + Send
        + Sync,
>;

fn approve<F, Fut>(f: F) -> Approve
where
    F: Fn(WorkspaceWriteApprovalDescriptor, CancellationToken) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<bool, String>> + Send + 'static,
{
    Arc::new(move |prompt, signal| Box::pin(f(prompt, signal)))
}

type ReadWorkspace = Arc<dyn Fn() -> Option<WorkspaceRecord> + Send + Sync>;

/// TS `brokerInput(workspace, overrides)`: every field the TS cases override.
struct Overrides {
    authority: Option<SubagentAuthorityV2>,
    child_label: &'static str,
    ledger: Option<Arc<Mutex<SubagentApprovalLedgerV2>>>,
    current_authority: Option<Arc<dyn Fn() -> Option<SubagentAuthorityV2> + Send + Sync>>,
    current_workspace: Option<ReadWorkspace>,
    request_approval: Approve,
    registry: Option<Arc<WorkspaceOperationRegistry>>,
    now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
    implementer_run_grant: bool,
    parent_permission: Option<WorkspacePermission>,
}

impl Default for Overrides {
    fn default() -> Self {
        Self {
            authority: None,
            child_label: "Edit one file",
            ledger: None,
            current_authority: None,
            current_workspace: None,
            request_approval: approve(|_, _| async { Ok(true) }),
            registry: None,
            now: None,
            implementer_run_grant: false,
            parent_permission: None,
        }
    }
}

fn ledger(now: impl Fn() -> i64 + Send + Sync + 'static) -> Arc<Mutex<SubagentApprovalLedgerV2>> {
    let ids = Arc::new(AtomicUsize::new(0));
    Arc::new(Mutex::new(SubagentApprovalLedgerV2::with_hooks(
        Arc::new(now),
        Arc::new(move || format!("approval-{}", ids.fetch_add(1, Ordering::SeqCst) + 1)),
    )))
}

fn broker(workspace: &WorkspaceRecord, overrides: Overrides) -> SubagentWorkspaceWriteApprovalBrokerV2 {
    let granted = overrides.authority.unwrap_or_else(|| authority(workspace));
    let current_authority = overrides.current_authority.unwrap_or_else(|| {
        let granted = granted.clone();
        Arc::new(move || Some(granted.clone()))
    });
    let current_workspace = overrides.current_workspace.unwrap_or_else(|| {
        let workspace = workspace.clone();
        Arc::new(move || Some(workspace.clone()))
    });
    let request_approval = overrides.request_approval;
    SubagentWorkspaceWriteApprovalBrokerV2::new(SubagentWorkspaceWriteApprovalBrokerV2Input {
        authority: granted,
        child_id: "child-write".to_owned(),
        child_label: overrides.child_label.to_owned(),
        workspace: workspace.clone(),
        parent_permission: overrides.parent_permission,
        workspace_root: root(workspace),
        bindings: vec![
            SubagentWorkspaceWriteToolBindingV2 {
                tool_name: "write_file".to_owned(),
                operation: SubagentFileMutationOperation::Write,
            },
            SubagentWorkspaceWriteToolBindingV2 {
                tool_name: "edit_file".to_owned(),
                operation: SubagentFileMutationOperation::Edit,
            },
        ],
        ledger: overrides.ledger.unwrap_or_else(|| ledger(|| 1_000)),
        current_authority: Arc::new(move |_| current_authority()),
        current_workspace: Arc::new(move |_| {
            let workspace = current_workspace();
            Box::pin(async move { workspace })
        }),
        validate_workspace: Arc::new(|_| Box::pin(async { Ok(()) })),
        request_approval: Arc::new(move |prompt, signal, _| request_approval(prompt, signal)),
        binary: None,
        test_hooks: None,
        run_signal: None,
        implementer_run_grant: overrides.implementer_run_grant,
        pre_granted_run_grant: None,
        registry: overrides.registry,
        now: Some(overrides.now.unwrap_or_else(|| Arc::new(|| 1_000))),
    })
    .unwrap()
}

/// A fixture whose run can be revoked the way production revokes one: the authority disappears
/// and the run's ledger entries are cancelled together.
struct Revocable {
    broker: Arc<SubagentWorkspaceWriteApprovalBrokerV2>,
    ledger: Arc<Mutex<SubagentApprovalLedgerV2>>,
    revoke: Arc<dyn Fn() + Send + Sync>,
}

fn revocable_broker(workspace: &WorkspaceRecord, overrides: Overrides) -> Revocable {
    let granted = authority(workspace);
    let ledger = ledger(|| 1_000);
    let revoked = Arc::new(AtomicBool::new(false));
    let revoke: Arc<dyn Fn() + Send + Sync> = {
        let (revoked, ledger, run_id) = (Arc::clone(&revoked), Arc::clone(&ledger), granted.run_id.clone());
        Arc::new(move || {
            revoked.store(true, Ordering::SeqCst);
            ledger.lock().unwrap().cancel_run(&run_id);
        })
    };
    let current = granted.clone();
    let broker = broker(
        workspace,
        Overrides {
            authority: Some(granted),
            ledger: Some(Arc::clone(&ledger)),
            current_authority: Some(Arc::new(move || (!revoked.load(Ordering::SeqCst)).then(|| current.clone()))),
            ..overrides
        },
    );
    Revocable { broker: Arc::new(broker), ledger, revoke }
}

fn exact_details(prompt: &WorkspaceWriteApprovalDescriptor) -> SubagentWorkspaceWriteApprovalDetails {
    match &prompt.details {
        WorkspaceWriteApprovalDetails::Exact(details) => details.clone(),
        other => panic!("expected exact write details, got {other:?}"),
    }
}

fn line_changes(additions: usize, deletions: usize) -> Option<SubagentFileLineChanges> {
    Some(SubagentFileLineChanges { kind: "file_line_changes".to_owned(), version: 1, additions, deletions })
}

fn assert_rejects_matching(result: Result<WorkspaceWriteToolResult, String>, needle: &str) {
    let error = result.expect_err("the call must reject");
    assert!(error.contains(needle), "expected {needle:?} in {error:?}");
}

fn pending_count(ledger: &Arc<Mutex<SubagentApprovalLedgerV2>>) -> usize {
    ledger.lock().unwrap().pending_count()
}

/// ts: run grant singleflights concurrent calls and cannot revive after revoke
#[tokio::test]
async fn run_grant_singleflights_concurrent_calls_and_cannot_revive_after_revoke() {
    let fx = test_workspace();
    let granted = authority(&fx.workspace);
    let requests = Arc::new(AtomicUsize::new(0));
    let settle: Arc<Mutex<Option<oneshot::Sender<bool>>>> = Arc::default();
    let grant = Arc::new(SubagentRunGrantV2::with_clock(&granted, GateAccess::Ask, None, Arc::new(|| 1_000)));
    let request = {
        let (requests, settle) = (Arc::clone(&requests), Arc::clone(&settle));
        move || {
            requests.fetch_add(1, Ordering::SeqCst);
            let (tx, rx) = oneshot::channel();
            *settle.lock().unwrap() = Some(tx);
            async move { Ok(rx.await.unwrap_or(false)) }
        }
    };
    let first = tokio::spawn({
        let (grant, granted, request) = (Arc::clone(&grant), granted.clone(), request.clone());
        async move { grant.ensure(&granted, GateAccess::Ask, request).await }
    });
    let second = tokio::spawn({
        let (grant, granted, request) = (Arc::clone(&grant), granted.clone(), request.clone());
        async move { grant.ensure(&granted, GateAccess::Ask, request).await }
    });
    while settle.lock().unwrap().is_none() {
        tokio::task::yield_now().await;
    }
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    assert_eq!(requests.load(Ordering::SeqCst), 1);
    grant.revoke();
    let _ = settle.lock().unwrap().take().unwrap().send(true);
    assert!(!first.await.unwrap());
    assert!(!second.await.unwrap());
    assert!(!grant.valid(&granted, GateAccess::Ask));
    assert!(!grant.ensure(&granted, GateAccess::Ask, request).await);
    assert_eq!(requests.load(Ordering::SeqCst), 1);

    let clock = Arc::new(AtomicI64::new(1_000));
    let expiry_requests = Arc::new(AtomicUsize::new(0));
    let expiring = {
        let clock = Arc::clone(&clock);
        SubagentRunGrantV2::with_clock(&granted, GateAccess::Ask, None, Arc::new(move || clock.load(Ordering::SeqCst)))
    };
    let approve = {
        let expiry_requests = Arc::clone(&expiry_requests);
        move || {
            expiry_requests.fetch_add(1, Ordering::SeqCst);
            async { Ok(true) }
        }
    };
    assert!(expiring.ensure(&granted, GateAccess::Ask, approve.clone()).await);
    clock.store(granted.expires_at, Ordering::SeqCst);
    assert!(!expiring.ensure(&granted, GateAccess::Ask, approve).await);
    assert_eq!(expiry_requests.load(Ordering::SeqCst), 1);
}

/// ts: attended write binds structured preview and commits exactly once
#[tokio::test]
async fn attended_write_binds_structured_preview_and_commits_exactly_once() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let fx = test_workspace();
    let details: Arc<Mutex<Option<SubagentWorkspaceWriteApprovalDetails>>> = Arc::default();
    let seen = Arc::clone(&details);
    let broker = broker(
        &fx.workspace,
        Overrides {
            request_approval: approve(move |prompt, _| {
                *seen.lock().unwrap() = Some(exact_details(&prompt));
                async { Ok(true) }
            }),
            ..Overrides::default()
        },
    );
    let args = json!({ "path": "notes.txt", "content": "alpha\u{2028}beta\u{2029}gamma\n" });
    assert_eq!(broker.before_tool_call(call("write_file", args.clone(), "call-write"), None).await, None);
    let details = details.lock().unwrap().clone().unwrap();
    assert_eq!(details.kind, "subagent-workspace-write");
    assert_eq!(details.operation, "create");
    assert!(!details.command_will_run);
    assert!(details.refuse_if_changed);
    assert!(details.diff_preview.contains("\\u{2028}"), "{}", details.diff_preview);
    assert!(details.diff_preview.contains("\\u{2029}"), "{}", details.diff_preview);

    let result = broker.execute(execute_input("write_file", args.clone(), "call-write")).await.unwrap();
    assert!(result.text.contains("committed"), "{}", result.text);
    // Line counts, never contents, so the helper's step can show +1 like the main chat.
    assert_eq!(result.details, line_changes(1, 0));
    assert_eq!(read(&fx.workspace, "notes.txt").unwrap(), "alpha\u{2028}beta\u{2029}gamma\n");
    assert_rejects_matching(broker.execute(execute_input("write_file", args, "call-write")).await, "one-shot approval");
    broker.shutdown().await;
}

/// ts: implementer Ask grants writes once across independent file mutations and refuses workspace drift
#[tokio::test]
async fn implementer_ask_grants_writes_once_across_independent_file_mutations_and_refuses_workspace_drift() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let fx = test_workspace();
    let live = Arc::new(Mutex::new(fx.workspace.clone()));
    let prompts = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&prompts);
    let read_live = Arc::clone(&live);
    let broker = broker(
        &fx.workspace,
        Overrides {
            implementer_run_grant: true,
            parent_permission: Some(WorkspacePermission::Ask),
            current_workspace: Some(Arc::new(move || Some(read_live.lock().unwrap().clone()))),
            request_approval: approve(move |prompt, _| {
                counted.fetch_add(1, Ordering::SeqCst);
                let WorkspaceWriteApprovalDetails::RunGrant(grant) = &prompt.details else {
                    panic!("expected run-grant details, got {:?}", prompt.details);
                };
                assert_eq!(grant.kind, "subagent-run-grant");
                assert_eq!(grant.lane, "write");
                async { Ok(true) }
            }),
            ..Overrides::default()
        },
    );
    for (index, name) in ["first.txt", "second.txt"].into_iter().enumerate() {
        let id = format!("call-write-{index}");
        let args = json!({ "path": name, "content": format!("value {index}\n") });
        assert_eq!(broker.before_tool_call(call("write_file", args.clone(), &id), None).await, None);
        broker.execute(execute_input("write_file", args, &id)).await.unwrap();
        assert_eq!(read(&fx.workspace, name).unwrap(), format!("value {index}\n"));
    }
    assert_eq!(prompts.load(Ordering::SeqCst), 1);
    // `workspace.updatedAt += 1`: the live workspace record drifts.
    live.lock().unwrap().updated_at += 1;
    let third = json!({ "path": "third.txt", "content": "blocked\n" });
    assert_eq!(
        broker.before_tool_call(call("write_file", third, "call-write-third"), None).await.map(|b| b.block),
        Some(true)
    );
    assert_eq!(prompts.load(Ordering::SeqCst), 1);
    broker.shutdown().await;
}

/// ts: implementer Full makes multiple edits without approval cards
#[tokio::test]
async fn implementer_full_makes_multiple_edits_without_approval_cards() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let mut fx = test_workspace();
    fx.workspace.permission = WorkspacePermission::Full;
    std::fs::write(std::path::Path::new(&root(&fx.workspace)).join("notes.txt"), "one\n").unwrap();
    let broker = broker(
        &fx.workspace,
        Overrides {
            implementer_run_grant: true,
            parent_permission: Some(WorkspacePermission::Full),
            request_approval: approve(|_, _| async { Err("Full must not request approval".to_owned()) }),
            ..Overrides::default()
        },
    );
    for (index, old_string, new_string) in [(0, "one", "two"), (1, "two", "three")] {
        let id = format!("call-edit-{index}");
        let args = json!({ "path": "notes.txt", "old_string": old_string, "new_string": new_string });
        assert_eq!(broker.before_tool_call(call("edit_file", args.clone(), &id), None).await, None);
        let result = broker.execute(execute_input("edit_file", args, &id)).await.unwrap();
        assert_eq!(result.details, line_changes(1, 1));
    }
    assert_eq!(read(&fx.workspace, "notes.txt").unwrap(), "three\n");
    broker.shutdown().await;
}

/// ts: implementer Full cannot write hook or agent settings files but still writes skills
#[tokio::test]
async fn implementer_full_cannot_write_hook_or_agent_settings_files_but_still_writes_skills() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let mut fx = test_workspace();
    fx.workspace.permission = WorkspacePermission::Full;
    let root = std::path::PathBuf::from(root(&fx.workspace));
    std::fs::create_dir_all(root.join(".claude/skills/x")).unwrap();
    std::fs::write(root.join(".claude/settings.json"), "{\"hooks\":{}}\n").unwrap();
    let broker = broker(
        &fx.workspace,
        Overrides {
            implementer_run_grant: true,
            parent_permission: Some(WorkspacePermission::Full),
            request_approval: approve(|_, _| async { Err("Full must not request approval".to_owned()) }),
            ..Overrides::default()
        },
    );
    // `/cannot change hook or agent settings files[\s\S]*Settings → Hooks/u`
    let refusal = |reason: &str| {
        reason
            .find("cannot change hook or agent settings files")
            .is_some_and(|at| reason[at..].contains("Settings → Skills & Connectors → Hooks"))
    };
    let attempts = [
        ("write_file", json!({ "path": ".claude/settings.json", "content": "{}\n" })),
        ("write_file", json!({ "path": ".claude/settings.local.json", "content": "{}\n" })),
        ("write_file", json!({ "path": ".aiden/hooks.json", "content": "{}\n" })),
        ("write_file", json!({ "path": ".Codex/Config.toml", "content": "x = 1\n" })),
        ("edit_file", json!({ "path": ".claude/settings.json", "old_string": "{}", "new_string": "[]" })),
    ];
    for (index, (tool_name, args)) in attempts.into_iter().enumerate() {
        let path = args.get("path").and_then(Value::as_str).unwrap().to_owned();
        let result = broker.before_tool_call(call(tool_name, args, &format!("call-protected-{index}")), None).await;
        assert_eq!(result.as_ref().map(|b| b.block), Some(true), "{path}");
        assert!(refusal(&result.map(|b| b.reason).unwrap_or_default()), "{path}");
    }
    assert_eq!(std::fs::read_to_string(root.join(".claude/settings.json")).unwrap(), "{\"hooks\":{}}\n");
    assert_eq!(std::fs::metadata(root.join(".aiden")).unwrap_err().kind(), std::io::ErrorKind::NotFound);
    assert_eq!(
        std::fs::metadata(root.join(".claude/settings.local.json")).unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );

    let skill = json!({ "path": ".claude/skills/x/SKILL.md", "content": "# x\n" });
    assert_eq!(broker.before_tool_call(call("write_file", skill.clone(), "call-skill"), None).await, None);
    broker.execute(execute_input("write_file", skill, "call-skill")).await.unwrap();
    assert_eq!(std::fs::read_to_string(root.join(".claude/skills/x/SKILL.md")).unwrap(), "# x\n");
    broker.shutdown().await;
}

/// ts: stored Full workspace still asks when the parent turn is Ask
#[tokio::test]
async fn stored_full_workspace_still_asks_when_the_parent_turn_is_ask() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let mut fx = test_workspace();
    fx.workspace.permission = WorkspacePermission::Full;
    let prompts = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&prompts);
    let broker = broker(
        &fx.workspace,
        Overrides {
            implementer_run_grant: true,
            parent_permission: Some(WorkspacePermission::Ask),
            request_approval: approve(move |_, _| {
                counted.fetch_add(1, Ordering::SeqCst);
                async { Ok(true) }
            }),
            ..Overrides::default()
        },
    );
    let args = json!({ "path": "narrowed.txt", "content": "authorized\n" });
    assert_eq!(broker.before_tool_call(call("write_file", args.clone(), "call-write"), None).await, None);
    broker.execute(execute_input("write_file", args, "call-write")).await.unwrap();
    assert_eq!(prompts.load(Ordering::SeqCst), 1);
    broker.shutdown().await;
}

/// ts: approval is bound to original arguments and a conflict preserves the external file
#[tokio::test]
async fn approval_is_bound_to_original_arguments_and_a_conflict_preserves_the_external_file() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let fx = test_workspace();
    let target = std::path::Path::new(&root(&fx.workspace)).join("bounded.txt");
    std::fs::write(&target, "before\n").unwrap();
    let broker = broker(&fx.workspace, Overrides::default());
    let args = json!({ "path": "bounded.txt", "old_string": "before", "new_string": "after" });
    assert_eq!(broker.before_tool_call(call("edit_file", args, "call-write"), None).await, None);
    let changed = json!({ "path": "bounded.txt", "old_string": "before", "new_string": "different" });
    assert_rejects_matching(
        broker.execute(execute_input("edit_file", changed, "call-write")).await,
        "changed and was preserved",
    );
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "before\n");
    broker.shutdown().await;
}

/// ts: wrong execute tool name consumes approval and settles helper, ledger, and admission
#[tokio::test]
async fn wrong_execute_tool_name_consumes_approval_and_settles_helper_ledger_and_admission() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let fx = test_workspace();
    let ledger = ledger(|| 1_000);
    let registry = Arc::new(WorkspaceOperationRegistry::new());
    let broker = broker(
        &fx.workspace,
        Overrides { ledger: Some(Arc::clone(&ledger)), registry: Some(Arc::clone(&registry)), ..Overrides::default() },
    );
    let args = json!({ "path": "mismatch.txt", "content": "approved\n" });
    assert_eq!(broker.before_tool_call(call("write_file", args, "call-write"), None).await, None);
    assert_eq!(pending_count(&ledger), 1);
    let edit = json!({ "path": "mismatch.txt", "old_string": "approved", "new_string": "changed" });
    assert_rejects_matching(
        broker.execute(execute_input("edit_file", edit, "call-write")).await,
        "changed and was preserved",
    );
    assert_eq!(pending_count(&ledger), 0);
    registry.cancel_and_settle(&fx.workspace.id, Some(100)).await.unwrap();
    assert!(read(&fx.workspace, "mismatch.txt").is_err());
}

/// ts: model schema and broker reject paths longer than the approval UI can show
#[tokio::test]
async fn model_schema_and_broker_reject_paths_longer_than_the_approval_ui_can_show() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let fx = test_workspace();
    let too_long_path = format!("{}/{}/{}", "a".repeat(250), "b".repeat(250), "c".repeat(20));
    assert!(too_long_path.chars().count() > SUBAGENT_WORKSPACE_WRITE_PATH_LIMIT);
    let (tools, _) = create_subagent_workspace_write_tools(false);
    let write_tool = tools.iter().find(|tool| tool.name == "write_file").expect("write_file tool");
    // `new Ajv().compile(writeTool.parameters)`: a JSON Schema validator over the model schema.
    let schema = serde_json::to_value(&write_tool.parameters).unwrap();
    let validate = jsonschema::validator_for(&schema).unwrap();
    assert!(!validate.is_valid(&serde_json::json!({ "path": too_long_path, "content": "value\n" })));
    let approvals = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&approvals);
    let broker = broker(
        &fx.workspace,
        Overrides {
            request_approval: approve(move |_, _| {
                counted.fetch_add(1, Ordering::SeqCst);
                async { Ok(true) }
            }),
            ..Overrides::default()
        },
    );
    let result = broker
        .before_tool_call(
            call("write_file", json!({ "path": too_long_path, "content": "value\n" }), "call-write"),
            None,
        )
        .await;
    assert_eq!(result.as_ref().map(|b| b.block), Some(true));
    assert!(result.unwrap().reason.contains("invalid"));
    assert_eq!(approvals.load(Ordering::SeqCst), 0);
    broker.shutdown().await;
}

/// ts: approval details safely escape and bound host-owned labels
#[tokio::test]
async fn approval_details_safely_escape_and_bound_host_owned_labels() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let fx = test_workspace();
    let base = root(&fx.workspace);
    let workspace = WorkspaceRecord {
        name: format!(" \u{202e}{} ", "Workspace".repeat(30)),
        managed_worktree: Some(ManagedWorktreeInfo {
            repository_path: base.clone(),
            worktree_path: base,
            branch: format!(" \u{2066}{} ", "branch".repeat(40)),
            worktree_git_dir: None,
            ownership_token: None,
            worktree_device: None,
            worktree_inode: None,
            created_from_head: "a".repeat(40),
        }),
        ..fx.workspace.clone()
    };
    let details: Arc<Mutex<Option<SubagentWorkspaceWriteApprovalDetails>>> = Arc::default();
    let seen = Arc::clone(&details);
    let broker = broker(
        &workspace,
        Overrides {
            child_label: " \u{202e}Child label ",
            request_approval: approve(move |prompt, _| {
                *seen.lock().unwrap() = Some(exact_details(&prompt));
                async { Ok(false) }
            }),
            ..Overrides::default()
        },
    );
    let result = broker
        .before_tool_call(call("write_file", json!({ "path": "safe.txt", "content": "value\n" }), "call-write"), None)
        .await;
    assert_eq!(result.map(|b| b.block), Some(true));
    let details = details.lock().unwrap().clone().expect("details");
    let js_len = |value: &str| value.encode_utf16().count();
    assert!(js_len(&details.child_label) <= SUBAGENT_WORKSPACE_WRITE_CHILD_LABEL_LIMIT);
    assert!(js_len(&details.workspace_label) <= SUBAGENT_WORKSPACE_WRITE_WORKSPACE_LABEL_LIMIT);
    assert!(js_len(details.worktree_label.as_deref().unwrap_or("")) <= SUBAGENT_WORKSPACE_WRITE_WORKTREE_LABEL_LIMIT);
    assert!(details.child_label.contains("\\u{0020}\\u{202e}"), "{}", details.child_label);
    assert!(details.workspace_label.contains("\\u{0020}\\u{202e}"), "{}", details.workspace_label);
    assert!(details.worktree_label.as_deref().unwrap_or("").contains("\\u{0020}\\u{2066}"));
    assert_eq!(details.path, "safe.txt");
    broker.shutdown().await;
}

/// ts: concurrent duplicate preparation is blocked while the first approval is pending
#[tokio::test]
async fn concurrent_duplicate_preparation_is_blocked_while_the_first_approval_is_pending() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let fx = test_workspace();
    let (resolve_approval, approval) = oneshot::channel::<bool>();
    let approval = Arc::new(tokio::sync::Mutex::new(Some(approval)));
    let started = Gate::new();
    let approval_started = started.clone();
    let broker = Arc::new(broker(
        &fx.workspace,
        Overrides {
            request_approval: approve(move |_, _| {
                approval_started.open();
                let approval = Arc::clone(&approval);
                async move {
                    let receiver = approval.lock().await.take().unwrap();
                    Ok(receiver.await.unwrap_or(false))
                }
            }),
            ..Overrides::default()
        },
    ));
    let request = call("write_file", json!({ "path": "duplicate.txt", "content": "one\n" }), "call-write");
    let first = tokio::spawn({
        let (broker, request) = (Arc::clone(&broker), request.clone());
        async move { broker.before_tool_call(request, None).await }
    });
    started.wait().await;
    let duplicate = broker.before_tool_call(request, None).await;
    assert_eq!(duplicate.as_ref().map(|b| b.block), Some(true));
    assert!(duplicate.unwrap().reason.contains("already prepared"));
    resolve_approval.send(false).unwrap();
    assert_eq!(first.await.unwrap().map(|b| b.block), Some(true));
    broker.shutdown().await;
}

/// ts: workspace cancellation aborts a pending approval and drains its registry admission
#[tokio::test]
async fn workspace_cancellation_aborts_a_pending_approval_and_drains_its_registry_admission() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let fx = test_workspace();
    let registry = Arc::new(WorkspaceOperationRegistry::new());
    let started = Gate::new();
    let approval_started = started.clone();
    let broker = Arc::new(broker(
        &fx.workspace,
        Overrides {
            registry: Some(Arc::clone(&registry)),
            request_approval: approve(move |_, signal| {
                approval_started.open();
                async move {
                    signal.cancelled().await;
                    Ok(false)
                }
            }),
            ..Overrides::default()
        },
    ));
    let pending = tokio::spawn({
        let broker = Arc::clone(&broker);
        async move {
            broker
                .before_tool_call(
                    call("write_file", json!({ "path": "cancelled.txt", "content": "never\n" }), "call-write"),
                    None,
                )
                .await
        }
    });
    started.wait().await;
    registry.cancel_and_settle(&fx.workspace.id, Some(2_000)).await.unwrap();
    let result = pending.await.unwrap();
    assert_eq!(result.as_ref().map(|b| b.block), Some(true));
    assert!(result.unwrap().reason.contains("cancelled"));
    assert!(read(&fx.workspace, "cancelled.txt").is_err());
    broker.shutdown().await;
}

/// ts: live workspace revision is revalidated after approval and before commit
#[tokio::test]
async fn live_workspace_revision_is_revalidated_after_approval_and_before_commit() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let fx = test_workspace();
    let current = Arc::new(Mutex::new(fx.workspace.clone()));
    let read_current = Arc::clone(&current);
    let broker = broker(
        &fx.workspace,
        Overrides {
            current_workspace: Some(Arc::new(move || Some(read_current.lock().unwrap().clone()))),
            ..Overrides::default()
        },
    );
    let args = json!({ "path": "revision.txt", "content": "approved\n" });
    assert_eq!(broker.before_tool_call(call("write_file", args.clone(), "call-write"), None).await, None);
    // After approval, before commit: `current = { ...workspace, updatedAt: workspace.updatedAt + 1 }`.
    *current.lock().unwrap() = WorkspaceRecord { updated_at: fx.workspace.updated_at + 1, ..fx.workspace.clone() };
    assert_rejects_matching(
        broker.execute(execute_input("write_file", args, "call-write")).await,
        "changed and was preserved",
    );
    assert!(read(&fx.workspace, "revision.txt").is_err());
    broker.shutdown().await;
}

/// ts: revocation during the awaited workspace check before commit writes nothing
#[tokio::test]
async fn revocation_during_the_awaited_workspace_check_before_commit_writes_nothing() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let fx = test_workspace();
    let reads = Arc::new(AtomicUsize::new(0));
    let on_read: Arc<Mutex<Option<Arc<dyn Fn() + Send + Sync>>>> = Arc::default();
    let (counted, hook, workspace) = (Arc::clone(&reads), Arc::clone(&on_read), fx.workspace.clone());
    let Revocable { broker, ledger, revoke } = revocable_broker(
        &fx.workspace,
        Overrides {
            current_workspace: Some(Arc::new(move || {
                counted.fetch_add(1, Ordering::SeqCst);
                let hook = hook.lock().unwrap().clone();
                if let Some(hook) = hook {
                    hook();
                }
                Some(workspace.clone())
            })),
            ..Overrides::default()
        },
    );
    let args = json!({ "path": "revoked.txt", "content": "approved\n" });
    assert_eq!(broker.before_tool_call(call("write_file", args.clone(), "call-write"), None).await, None);
    let reads_at_approval = reads.load(Ordering::SeqCst);
    *on_read.lock().unwrap() = Some(revoke);
    assert!(broker.execute(execute_input("write_file", args, "call-write")).await.is_err());
    assert!(reads.load(Ordering::SeqCst) > reads_at_approval);
    assert!(read(&fx.workspace, "revoked.txt").is_err());
    assert_eq!(pending_count(&ledger), 0);
    broker.shutdown().await;
}

/// ts: revocation between the answer and authorization cannot authorize the write
#[tokio::test]
async fn revocation_between_the_answer_and_authorization_cannot_authorize_the_write() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let fx = test_workspace();
    let revoke_now: Arc<Mutex<Option<Arc<dyn Fn() + Send + Sync>>>> = Arc::default();
    let hook = Arc::clone(&revoke_now);
    let Revocable { broker, ledger, revoke } = revocable_broker(
        &fx.workspace,
        Overrides {
            request_approval: approve(move |_, _| {
                let revoke = hook.lock().unwrap().clone();
                if let Some(revoke) = revoke {
                    revoke();
                }
                async { Ok(true) }
            }),
            ..Overrides::default()
        },
    );
    *revoke_now.lock().unwrap() = Some(revoke);
    let args = json!({ "path": "late-yes.txt", "content": "approved\n" });
    assert_eq!(
        broker.before_tool_call(call("write_file", args.clone(), "call-write"), None).await.map(|b| b.block),
        Some(true)
    );
    assert_rejects_matching(
        broker.execute(execute_input("write_file", args, "call-write")).await,
        "no live one-shot approval",
    );
    assert!(read(&fx.workspace, "late-yes.txt").is_err());
    assert_eq!(pending_count(&ledger), 0);
    broker.shutdown().await;
}

/// ts: an expiry that lands during the final check writes nothing
#[tokio::test]
async fn an_expiry_that_lands_during_the_final_check_writes_nothing() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let fx = test_workspace();
    let granted = authority(&fx.workspace);
    let clock = Arc::new(AtomicI64::new(1_000));
    let on_read: Arc<Mutex<Option<Arc<dyn Fn() + Send + Sync>>>> = Arc::default();
    let (ledger_clock, broker_clock, hook, workspace) =
        (Arc::clone(&clock), Arc::clone(&clock), Arc::clone(&on_read), fx.workspace.clone());
    let current = granted.clone();
    let broker = broker(
        &fx.workspace,
        Overrides {
            authority: Some(granted.clone()),
            ledger: Some(ledger(move || ledger_clock.load(Ordering::SeqCst))),
            current_authority: Some(Arc::new(move || Some(current.clone()))),
            current_workspace: Some(Arc::new(move || {
                let hook = hook.lock().unwrap().clone();
                if let Some(hook) = hook {
                    hook();
                }
                Some(workspace.clone())
            })),
            now: Some(Arc::new(move || broker_clock.load(Ordering::SeqCst))),
            ..Overrides::default()
        },
    );
    let args = json!({ "path": "expired.txt", "content": "approved\n" });
    assert_eq!(broker.before_tool_call(call("write_file", args.clone(), "call-write"), None).await, None);
    let expires_at = granted.expires_at;
    let expire = Arc::clone(&clock);
    *on_read.lock().unwrap() = Some(Arc::new(move || expire.store(expires_at, Ordering::SeqCst)));
    assert!(broker.execute(execute_input("write_file", args, "call-write")).await.is_err());
    assert!(read(&fx.workspace, "expired.txt").is_err());
    broker.shutdown().await;
}

/// ts: a committed write's approval cannot be replayed, even after the file changes
#[tokio::test]
async fn a_committed_write_s_approval_cannot_be_replayed_even_after_the_file_changes() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let fx = test_workspace();
    let target = std::path::Path::new(&root(&fx.workspace)).join("once.txt");
    let Revocable { broker, .. } = revocable_broker(&fx.workspace, Overrides::default());
    let args = json!({ "path": "once.txt", "content": "approved\n" });
    assert_eq!(broker.before_tool_call(call("write_file", args.clone(), "call-write"), None).await, None);
    broker.execute(execute_input("write_file", args.clone(), "call-write")).await.unwrap();
    std::fs::write(&target, "person edited this\n").unwrap();
    assert_rejects_matching(
        broker.execute(execute_input("write_file", args, "call-write")).await,
        "no live one-shot approval",
    );
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "person edited this\n");
    broker.shutdown().await;
}

/// ts: two concurrent executes of one approval commit at most once
#[tokio::test]
async fn two_concurrent_executes_of_one_approval_commit_at_most_once() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let fx = test_workspace();
    let Revocable { broker, .. } = revocable_broker(&fx.workspace, Overrides::default());
    let args = json!({ "path": "race.txt", "content": "approved\n" });
    assert_eq!(broker.before_tool_call(call("write_file", args.clone(), "call-write"), None).await, None);
    let (first, second) = tokio::join!(
        broker.execute(execute_input("write_file", args.clone(), "call-write")),
        broker.execute(execute_input("write_file", args, "call-write")),
    );
    let mut statuses = [first, second].map(|result| if result.is_ok() { "fulfilled" } else { "rejected" });
    statuses.sort_unstable();
    assert_eq!(statuses, ["fulfilled", "rejected"]);
    assert_eq!(read(&fx.workspace, "race.txt").unwrap(), "approved\n");
    broker.shutdown().await;
}

/// ts: a run-grant answer that arrives after shutdown cannot authorize a write
#[tokio::test]
async fn a_run_grant_answer_that_arrives_after_shutdown_cannot_authorize_a_write() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let fx = test_workspace();
    let answer: Arc<Mutex<Option<oneshot::Sender<bool>>>> = Arc::default();
    let prompted = Gate::new();
    let (answer_slot, asked) = (Arc::clone(&answer), prompted.clone());
    let Revocable { broker, ledger, .. } = revocable_broker(
        &fx.workspace,
        Overrides {
            implementer_run_grant: true,
            request_approval: approve(move |_, _| {
                let (tx, rx) = oneshot::channel();
                *answer_slot.lock().unwrap() = Some(tx);
                asked.open();
                async move { Ok(rx.await.unwrap_or(false)) }
            }),
            ..Overrides::default()
        },
    );
    let args = json!({ "path": "late-grant.txt", "content": "approved\n" });
    let prepared = tokio::spawn({
        let (broker, args) = (Arc::clone(&broker), args.clone());
        async move { broker.before_tool_call(call("write_file", args, "call-write"), None).await }
    });
    prompted.wait().await;
    // `const stopped = broker.shutdown()` runs synchronously up to its first await.
    let stopped = broker.shutdown();
    tokio::pin!(stopped);
    poll_once(stopped.as_mut()).await;
    let _ = answer.lock().unwrap().take().unwrap().send(true);
    // `await prepared; await stopped`: the shutdown promise keeps running meanwhile, so drive both.
    let (prepared, ()) = tokio::time::timeout(Duration::from_secs(5), async { tokio::join!(prepared, stopped) })
        .await
        .expect("preparation and shutdown settle");
    assert_eq!(prepared.unwrap().map(|b| b.block), Some(true));
    assert_rejects_matching(
        broker.execute(execute_input("write_file", args, "call-write")).await,
        "no live one-shot approval",
    );
    assert!(read(&fx.workspace, "late-grant.txt").is_err());
    assert_eq!(pending_count(&ledger), 0);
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
