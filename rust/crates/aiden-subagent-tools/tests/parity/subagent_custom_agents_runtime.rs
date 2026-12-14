//! port-of: main/services/subagents/subagent-custom-agents.test.ts
//!
//! The custom-agent cases that drive the tools-crate runtime adapters (background retry/resume,
//! foreground retry preparation, foreground -> background detach). The parser, discovery, trust
//! store, tool schema, and supervisor-launch cases live in
//! `rust/crates/aiden-subagents/tests/parity/subagent_custom_agents.rs`.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_subagent_tools::background::launch::{
    LiveSubagentWorkspace, ResolvedSubagentModel, ResolvedSubagentModelRuntime, ResolvedSubagentProvider,
};
use aiden_subagents::wire::{SubagentRunSnapshotV2, parse_subagent_run_snapshot_v2};
use serde_json::json;

/// `makeTestRuntime()`.
fn make_test_runtime() -> ResolvedSubagentModelRuntime {
    ResolvedSubagentModelRuntime {
        provider: ResolvedSubagentProvider {
            id: "openai".to_owned(),
            kind: "openai".to_owned(),
            label: "OpenAI".to_owned(),
            base_url: "https://api.openai.com/v1".to_owned(),
            needs_key: true,
            deployment: None,
            is_builtin: true,
        },
        model: ResolvedSubagentModel {
            provider: "openai".to_owned(),
            id: "gpt-4.1-mini".to_owned(),
            api: "openai-responses".to_owned(),
            base_url: Some("https://api.openai.com/v1".to_owned()),
            context_window: Some(128_000),
            max_tokens: Some(4_096),
        },
    }
}

fn counter_uuid() -> Arc<dyn Fn() -> String + Send + Sync> {
    let n = Arc::new(AtomicUsize::new(0));
    Arc::new(move || format!("u{}", n.fetch_add(1, Ordering::SeqCst)))
}

fn workspace(dir: &std::path::Path) -> LiveSubagentWorkspace {
    LiveSubagentWorkspace {
        id: "ws-1".to_owned(),
        name: "Repo".to_owned(),
        folder_path: Some(dir.to_string_lossy().into_owned()),
        permission: "ask".to_owned(),
        managed_worktree: None,
        created_at: 1_000,
        updated_at: 1_000,
    }
}

/// A terminal custom-agent snapshot (`agentName` set).
fn custom_agent_snapshot(run_id: &str, execution: &str, role: &str, agent_name: &str) -> SubagentRunSnapshotV2 {
    parse_subagent_run_snapshot_v2(&json!({
        "version": 2,
        "runId": run_id,
        "groupId": "g-1",
        "generationId": "gen-1",
        "childId": "child-1",
        "chatId": "chat-1",
        "workspaceId": "ws-1",
        "depth": 1,
        "execution": execution,
        "context": "fresh",
        "authorityRevision": 1,
        "role": role,
        "agentName": agent_name,
        "label": agent_name,
        "taskPreview": "Audit auth",
        "state": "failed",
        "modelId": "gpt-4.1-mini",
        "startedAt": 1000,
        "updatedAt": 2000,
        "finishedAt": 2000,
        "revision": 2,
        "turns": 1,
        "tools": 0,
        "tokens": 100,
        "milestones": [],
        "warnings": [],
    }))
    .expect("valid snapshot")
}

/// ts: refuses retry/resume of custom-agent runs in the legacy control adapter and strips agentName from V1 snapshots
#[tokio::test]
async fn refuses_retry_resume_of_custom_agent_runs_in_the_legacy_control_adapter_and_strips_agent_name_from_v1_snapshots()
 {
    use aiden_subagent_tools::background::retry_resume::{
        BackgroundRetryChatRecord, BackgroundRetryResumeDependencies, BackgroundRunScope,
        create_background_retry_resume_adapter,
    };
    use aiden_subagents::authority_v2::{SubagentAuthorityV2, SubagentBudgetV2, SubagentCapabilitySetV2};
    use aiden_subagents::run_store_v2::BackgroundSubagentRunV2;
    use aiden_subagents::wire::{SubagentContextModeV2, SubagentExecutionModeV2, adapt_subagent_run_snapshot_v2_to_v1};

    let root = tempfile::tempdir().unwrap();
    let workspace_dir = root.path().join("workspace");
    std::fs::create_dir_all(&workspace_dir).unwrap();

    let authority = SubagentAuthorityV2 {
        version: 2,
        grant_id: "g-1".to_owned(),
        tree_root_id: "r-1".to_owned(),
        run_id: "r-1".to_owned(),
        parent_run_id: None,
        depth: 1,
        authority_revision: 1,
        generation_id: "gen-1".to_owned(),
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        workspace_revision: "a".repeat(64),
        owner_document_id: "doc-1".to_owned(),
        provider_fingerprint: "b".repeat(64),
        model_fingerprint: "c".repeat(64),
        context_revision: "d".repeat(64),
        execution: SubagentExecutionModeV2::Background,
        context: SubagentContextModeV2::Fresh,
        thinking_level: "off".to_owned(),
        capabilities: SubagentCapabilitySetV2 {
            workspace_read: true,
            workspace_write: false,
            shell: false,
            web: false,
            delegation: false,
            mcp: Vec::new(),
        },
        budgets: SubagentBudgetV2 {
            deadline_ms: 30_000,
            max_turns: 4,
            max_tool_calls: 8,
            max_output_chars: 8_000,
            max_tokens: 16_000,
            max_launches: 1,
            max_depth: 1,
            max_active: 1,
            max_queued: 1,
            max_network_operations: 1,
        },
        expires_at: 60_000,
    };
    let snapshot = custom_agent_snapshot("r-1", "background", "reviewer", "auditor");

    // V1 adapter must never leak custom agentName.
    let v1 = adapt_subagent_run_snapshot_v2_to_v1(&snapshot).expect("v1");
    assert!(serde_json::to_value(&v1).unwrap().get("agentName").is_none());

    let run: BackgroundSubagentRunV2 = serde_json::from_value(json!({
        "version": 2,
        "manifest": {
            "version": 2,
            "execution": "background",
            "context": "fresh",
            "reusableAuthority": false,
            "acceptedAt": 1000,
            "task": "Audit auth",
            "authority": authority,
            "customAgentName": "auditor",
            "customAgentDigest": "e".repeat(64),
        },
        "snapshot": serde_json::to_value(&snapshot).unwrap(),
        "events": [
            { "sequence": 1, "at": 1000, "kind": "accepted", "state": "queued" },
            { "sequence": 2, "at": 2000, "kind": "transition", "state": "failed" },
        ],
        "steering": [],
        "waitCount": 0,
        "waitedMs": 0,
    }))
    .expect("valid background run");

    let ws = workspace(&workspace_dir);
    let adapter = create_background_retry_resume_adapter(BackgroundRetryResumeDependencies {
        get_chat: Arc::new(|_| {
            Box::pin(async {
                Some(BackgroundRetryChatRecord {
                    id: "chat-1".to_owned(),
                    workspace_id: Some("ws-1".to_owned()),
                    provider_id: Some("openai".to_owned()),
                    model: Some("gpt-4.1-mini".to_owned()),
                    thinking_level: Some("off".to_owned()),
                    ..Default::default()
                })
            })
        }),
        get_workspace: Arc::new(move |_| {
            let ws = ws.clone();
            Box::pin(async move { Some(ws) })
        }),
        validate_workspace: Arc::new(|_| Box::pin(async { Ok(()) })),
        resolve_runtime: Arc::new(|_| Box::pin(async { Ok(make_test_runtime()) })),
        read_prior_transcript: None,
        worktree_manager: None,
        launch: Arc::new(|_| Box::pin(async { panic!("should not launch custom agent via legacy retry adapter") })),
        file_mutator_binary: None,
        shell_binary: None,
        store_is_v2: true,
        write_enabled: None,
        shell_enabled: None,
        worktree_enabled: None,
        structured_output_enabled: Arc::new(|| true),
        acceptance_gates_enabled: Arc::new(|| true),
        resolve_output_schema: None,
        resolve_acceptance_spec: None,
        resolve_lsp_prepass_enabled: None,
        resolve_response_model_verification: None,
        now: Arc::new(|| 3000),
        random_uuid: counter_uuid(),
    });
    let error = adapter
        .retry(&BackgroundRunScope { chat_id: "chat-1".to_owned(), workspace_id: "ws-1".to_owned() }, &run)
        .await
        .expect_err("custom-agent retry refused");
    assert!(error.to_lowercase().contains("custom-agent"), "{error}");
}

/// ts: fails closed on foreground retry of a custom-agent run (#158-1)
#[tokio::test]
async fn fails_closed_on_foreground_retry_of_a_custom_agent_run_158_1() {
    use aiden_subagent_tools::background::foreground_retry::{
        SubagentRetryPreparationDependenciesV2, SubagentRetryPreparationRequestV2, SubagentRetryStoreV2,
        create_subagent_retry_preparation_adapter_v2,
    };

    let adapter = create_subagent_retry_preparation_adapter_v2(SubagentRetryPreparationDependenciesV2 {
        store: SubagentRetryStoreV2 {
            selection_v2: true,
            reserve_run: Arc::new(|_| Box::pin(async { Ok(()) })),
            release_run_reservation: Arc::new(|_| {}),
            upsert: Arc::new(|_| Box::pin(async { Ok(()) })),
            has_acceptance_record: None,
        },
        control_update: Arc::new(|(_id, snap)| Box::pin(async move { Ok(snap) })),
        get_chat: Arc::new(|_| Box::pin(async { None })),
        get_workspace: Arc::new(|_| Box::pin(async { None })),
        validate_workspace: Arc::new(|_| Box::pin(async { Ok(()) })),
        resolve_runtime: Arc::new(|_| Box::pin(async { Ok(make_test_runtime()) })),
        resolve_lsp_prepass_enabled: None,
        resolve_response_model_verification: None,
        run_child: Arc::new(|_| Box::pin(async { panic!("should not run") })),
        write_enabled: None,
        file_mutator_binary: None,
        has_request_approval: false,
        capture_fork_context: None,
        on_snapshot: None,
        now: Arc::new(|| 3000),
        random_uuid: counter_uuid(),
    });
    let source = custom_agent_snapshot("fg-custom-1", "foreground", "implementer", "narrow-editor");
    let error = adapter
        .prepare(SubagentRetryPreparationRequestV2 {
            retry_of_run_id: source.run_id.clone(),
            source,
            owner_document_id: "doc-1".to_owned(),
            run_id: "fg-custom-2".to_owned(),
            child_id: "child-2".to_owned(),
            group_id: "g-2".to_owned(),
        })
        .await
        .err()
        .expect("custom-agent foreground retry refused");
    assert!(error.to_lowercase().contains("custom-agent"), "{error}");
}

/// Writes `.aiden/agents/<file>` in `workspace_dir` and approves its exact digest (TS
/// `service.load()` + `service.list()` + `service.approve({ source: "project", ... })`).
fn write_and_approve_project_agent(
    service: &aiden_subagents::agent_discovery::SubagentAgentsService,
    home_dir: &std::path::Path,
    workspace_dir: &std::path::Path,
    file: &str,
    markdown: &str,
) {
    use aiden_subagents::agent_discovery::{
        DiscoverWorkspace, approve_custom_subagent_on_disk, discover_subagent_agents,
    };
    use aiden_subagents::agent_trust_store::CustomAgentSource;
    let path = workspace_dir.join(".aiden").join("agents").join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, markdown).unwrap();
    service.load();
    let inventory = discover_subagent_agents(
        home_dir,
        &[DiscoverWorkspace {
            workspace_id: Some("ws-1".into()),
            workspace_name: Some("Repo".into()),
            workspace_root: workspace_dir.to_path_buf(),
        }],
        &service.trust_store,
    );
    let entry = inventory.project.iter().find(|e| e.relative_path.ends_with(file)).cloned().expect("listed");
    let digest = entry.definition.as_ref().expect("valid definition").digest.clone();
    approve_custom_subagent_on_disk(
        CustomAgentSource::Project,
        home_dir,
        Some(workspace_dir),
        &entry.relative_path,
        &digest,
        &service.trust_store,
    )
    .expect("approve");
}

/// The foreground supervisor's `runChild` capturing `input.policy.maxTurns`, with
/// `resolveCustomAgent: (name, wsRoot) => service.resolveForLaunch(name, wsRoot)`.
struct MaxTurnsHooks {
    service: aiden_subagents::agent_discovery::SubagentAgentsService,
    max_turns: std::sync::Mutex<Option<u32>>,
}

impl aiden_subagents::supervisor::SupervisorHooks for MaxTurnsHooks {
    fn resolve_custom_agent<'a>(
        &'a self,
        agent_name: &'a str,
        workspace_root: &'a str,
    ) -> aiden_subagents::acceptance::BoxFuture<
        'a,
        Result<aiden_subagents::agent_discovery::ResolvedApprovedCustomSubagent, String>,
    > {
        Box::pin(async move { self.service.resolve_for_launch(agent_name, Some(std::path::Path::new(workspace_root))) })
    }

    fn run_child<'a>(
        &'a self,
        input: aiden_subagents::supervisor::SupervisorChildInput,
    ) -> aiden_subagents::acceptance::BoxFuture<'a, Result<aiden_subagents::contracts::SubagentTaskResult, String>>
    {
        *self.max_turns.lock().unwrap() = Some(input.max_turns);
        Box::pin(async move {
            Ok(aiden_subagents::contracts::SubagentTaskResult {
                role: aiden_subagents::wire::SubagentRole::Reviewer,
                label: "Check".to_owned(),
                status: aiden_subagents::contracts::SubagentTaskStatus::Completed,
                summary: "ok".to_owned(),
                summary_truncated: None,
                warning: None,
                structured_output: None,
                structured_output_status: None,
                structured_output_source: None,
                output_schema_digest: None,
                acceptance_status: None,
                acceptance_blockers: None,
                lsp_blocker_count: None,
                lsp_blockers: None,
                usage: None,
                watchdog_status: None,
                changed_files: None,
            })
        })
    }
}

/// ts: enforces definition.maxTurns === 24 ceiling when task.maxTurns > 24 in both foreground and background (#158-2)
#[tokio::test]
async fn enforces_definition_max_turns_24_ceiling_when_task_max_turns_exceeds_24_in_foreground_and_background_158_2() {
    use aiden_subagents::contracts::{ParseSubagentToolRequestOptions, parse_subagent_tool_request};
    use aiden_subagents::supervisor::{SubagentSupervisor, SubagentSupervisorConfig, SupervisorPolicy};

    let root = tempfile::tempdir().unwrap();
    let profile_dir = root.path().join("profile");
    let home_dir = root.path().join("home");
    let workspace_dir = root.path().join("workspace");
    let (pd, hd) = (profile_dir.clone(), home_dir.clone());
    let service = aiden_subagents::agent_discovery::SubagentAgentsService::new(move || pd.clone(), move || hd.clone());
    write_and_approve_project_agent(
        &service,
        &home_dir,
        &workspace_dir,
        "capped-24.md",
        "---\nname: capped-24\ndescription: Audits authentication and trust boundaries.\nbaseRole: reviewer\nmaxTurns: 24\n---\n\nFocus strictly on authorization checks, input validation, and TOCTOU races.\n",
    );

    let hooks = Arc::new(MaxTurnsHooks { service, max_turns: std::sync::Mutex::new(None) });
    let supervisor = SubagentSupervisor::new(
        SubagentSupervisorConfig {
            generation_id: "gen-1".to_owned(),
            chat_id: "chat-1".to_owned(),
            workspace_id: "ws-1".to_owned(),
            provider_id: "openai".to_owned(),
            model_id: "gpt-4.1-mini".to_owned(),
            thinking_level: "off".to_owned(),
            default_execution: aiden_subagents::wire::SubagentExecutionModeV2::Foreground,
            policy: SupervisorPolicy::default(),
            clock: None,
            now_f64: None,
            uuid_fn: None,
            projector: None,
            health_metrics: None,
            on_live_snapshots: None,
            on_live_transcript: None,
        },
        hooks.clone(),
    )
    .with_workspace_root(workspace_dir.to_string_lossy().into_owned(), true);

    let parsed = parse_subagent_tool_request(
        &json!({ "tasks": [{
            "role": "reviewer",
            "label": "Check",
            "task": "Inspect code",
            "maxTurns": 40,
            "agent": "capped-24",
        }] }),
        &ParseSubagentToolRequestOptions { allow_custom_agents: true, ..ParseSubagentToolRequestOptions::default() },
    )
    .expect("request parses");
    supervisor.execute(parsed.clone()).await.expect("foreground run");
    assert_eq!(*hooks.max_turns.lock().unwrap(), Some(24));

    // Background: the launch normalizes the task through the resolved definition, and the
    // prepared authority's `budgets.maxTurns` is `task.maxTurns ?? MAX_SUBAGENT_CHILD_TURNS`.
    let resolved =
        hooks.service.resolve_for_launch("capped-24", Some(&workspace_dir)).expect("approved agent resolves");
    let mut background = parsed.clone();
    background.execution = Some(aiden_subagents::wire::SubagentExecutionModeV2::Background);
    let task = &background.tasks[0];
    let normalized = aiden_subagent_tools::background::launch::normalize_custom_agent_background_task(
        task,
        &resolved.definition,
        aiden_subagents::contracts::effective_subagent_task_capabilities(&background, task),
        vec!["read_file".to_owned(), "grep".to_owned()],
    )
    .expect("narrowed");
    let bg_launched_max_turns =
        aiden_subagent_tools::background::launch::background_authority_max_turns(&normalized.task);
    assert_eq!(bg_launched_max_turns, 24);
}

/// ts: preserves implicit implementer graceful degradation when shellEnabled is false (#158-3)
#[tokio::test]
async fn preserves_implicit_implementer_graceful_degradation_when_shell_enabled_is_false_158_3() {
    use aiden_subagent_tools::background::launch::{
        BackgroundTaskCapabilityInput, normalize_custom_agent_background_task,
        resolve_background_task_requested_capabilities,
    };
    use aiden_subagent_tools::file_mutation::workspace_write::WorkspacePermission;
    use aiden_subagents::contracts::{
        ParseSubagentToolRequestOptions, SubagentRequestedCapabilities, effective_subagent_task_capabilities,
        parse_subagent_tool_request,
    };
    use aiden_subagents::foreground_persistence::{
        ForegroundImplicitImplementer, ForegroundModelMeta, ForegroundPersistenceConfig,
        ForegroundSubagentPersistenceV2, ForegroundWorkspaceMeta, PrepareForegroundRunInput,
    };

    let root = tempfile::tempdir().unwrap();
    let profile_dir = root.path().join("profile");
    let home_dir = root.path().join("home");
    let workspace_dir = root.path().join("workspace");
    let (pd, hd) = (profile_dir.clone(), home_dir.clone());
    let service = aiden_subagents::agent_discovery::SubagentAgentsService::new(move || pd.clone(), move || hd.clone());
    write_and_approve_project_agent(
        &service,
        &home_dir,
        &workspace_dir,
        "clean-editor.md",
        "---\nname: clean-editor\ndescription: Audits authentication and trust boundaries.\nbaseRole: implementer\n---\n\nFocus strictly on authorization checks, input validation, and TOCTOU races.\n",
    );

    let parsed = parse_subagent_tool_request(
        &json!({ "tasks": [{
            "role": "implementer",
            "label": "Edit code",
            "task": "Update README",
            "agent": "clean-editor",
        }] }),
        &ParseSubagentToolRequestOptions { allow_custom_agents: true, ..ParseSubagentToolRequestOptions::default() },
    )
    .expect("request parses");

    // Background launch with writeEnabled: true, shellEnabled: false must succeed and drop shell.
    let resolved = service.resolve_for_launch("clean-editor", Some(&workspace_dir)).expect("approved agent resolves");
    let mut background = parsed.clone();
    background.execution = Some(aiden_subagents::wire::SubagentExecutionModeV2::Background);
    let original = &background.tasks[0];
    let normalized = normalize_custom_agent_background_task(
        original,
        &resolved.definition,
        effective_subagent_task_capabilities(&background, original),
        vec!["read_file".to_owned(), "grep".to_owned()],
    )
    .expect("narrowed");
    let bg_caps = resolve_background_task_requested_capabilities(&BackgroundTaskCapabilityInput {
        role: normalized.task.role,
        requested: effective_subagent_task_capabilities(&background, &normalized.task),
        caller_omitted_capabilities: original.capabilities.is_none(),
        custom_definition: Some(&resolved.definition),
        read_only_generation: false,
        write_enabled: true,
        shell_enabled: false,
        shell_binary: false,
        web_enabled: false,
        mcp_mutations_enabled: false,
        effective_permission: WorkspacePermission::Full,
    })
    .expect("implicit implementer degrades instead of failing");
    assert!(bg_caps.workspace_write);
    assert_eq!(bg_caps.shell, Some(false));

    // Foreground persistence with shellEnabled: false also succeeds when implicitImplementerShell is true.
    let fg_persistence = ForegroundSubagentPersistenceV2::new(ForegroundPersistenceConfig {
        selection: aiden_subagents::run_store_v2::SubagentRunStoreSelection::V2,
        generation_id: "gen-1".to_owned(),
        chat_id: "chat-1".to_owned(),
        workspace: ForegroundWorkspaceMeta {
            id: "ws-1".to_owned(),
            folder_path: workspace_dir.to_string_lossy().into_owned(),
            permission: "full".to_owned(),
            updated_at: 1_000,
        },
        parent_model: ForegroundModelMeta {
            provider_id: "openai".to_owned(),
            model_id: "gpt-4.1-mini".to_owned(),
            context_window: Some(128_000),
            thinking_level: "off".to_owned(),
        },
        owner_document_id: "doc-1".to_owned(),
        permission: "full".to_owned(),
        generation_permission: None,
        write_enabled: true,
        shell_enabled: false,
        shell_binary_available: false,
        web_enabled: false,
        mcp_mutations_enabled: false,
        mcp_mutation_host_available: false,
        has_approval_callback: true,
        mcp_inventory: Vec::new(),
        control: None,
        clock: Some(Arc::new(aiden_core::FakeClock::new(1_000))),
        on_upsert: None,
    });
    let all = SubagentRequestedCapabilities {
        workspace_read: true,
        workspace_write: true,
        shell: Some(true),
        delegate: None,
        web: false,
        mcp: Vec::new(),
        mcp_mutations: None,
    };
    let mut fg_task = parsed.tasks[0].clone();
    fg_task.capabilities = Some(all.clone());
    let prepared_fg = fg_persistence
        .prepare_run_with_implicit(
            PrepareForegroundRunInput {
                run_id: "run-fg-impl".to_owned(),
                group_id: "g-fg".to_owned(),
                child_id: "child-fg-impl".to_owned(),
                task: fg_task,
                requested_capabilities: Some(all),
                context_mode: aiden_subagents::wire::SubagentContextModeV2::Fresh,
                context_revision: "c".repeat(64),
                deadline_ms: 30_000,
                child_model_override: None,
            },
            ForegroundImplicitImplementer { write: true, shell: true },
        )
        .await
        .expect("foreground prepare succeeds");
    let authority = prepared_fg.authority.expect("V2 authority");
    assert!(authority.capabilities.workspace_write);
    assert!(!authority.capabilities.shell);
}

/// Detaches one foreground run (`run-fg-1`, reviewer `Audit auth`) through
/// `SubagentBackgroundBridge::detach_run` and returns the outcome plus the background launch payload.
async fn detach_foreground_run(
    custom_agent: Option<aiden_subagent_tools::background::launch::BackgroundCustomAgent>,
    agent_refinement: Option<aiden_subagents::role_catalog::SubagentRefinementPrompt>,
    agent_memory_prompt: Option<String>,
) -> (
    aiden_subagent_tools::background::detach::DetachedRunOutcome,
    aiden_subagent_tools::background::launch::BackgroundSubagentLaunchInputV2,
) {
    use aiden_subagent_tools::background::detach::{
        DetachableForegroundSubagentRun, SubagentBackgroundBridge, SubagentBackgroundDetachInput,
    };
    use aiden_subagent_tools::background::launch::BackgroundSubagentLaunchInputV2;
    use aiden_subagents::authority_v2::{
        CreateSubagentAuthorityV2Input, SubagentBudgetV2, SubagentCapabilitySetV2, create_subagent_authority_v2,
    };
    use aiden_subagents::contracts::{SubagentTaskRequest, SubagentTaskResult, SubagentTaskStatus};
    use aiden_subagents::wire::{SubagentContextModeV2, SubagentExecutionModeV2, SubagentRole};

    let root = tempfile::tempdir().unwrap();
    let workspace_dir = root.path().join("workspace");
    std::fs::create_dir_all(&workspace_dir).unwrap();

    let auth = create_subagent_authority_v2(CreateSubagentAuthorityV2Input {
        grant_id: "g-det".to_owned(),
        tree_root_id: "run-fg-1".to_owned(),
        run_id: "run-fg-1".to_owned(),
        parent_run_id: None,
        depth: 1,
        authority_revision: 1,
        generation_id: "gen-1".to_owned(),
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        workspace_revision: "a".repeat(64),
        owner_document_id: "doc-1".to_owned(),
        provider_fingerprint: "b".repeat(64),
        model_fingerprint: "c".repeat(64),
        context_revision: "d".repeat(64),
        execution: SubagentExecutionModeV2::Foreground,
        context: SubagentContextModeV2::Fresh,
        thinking_level: "off".to_owned(),
        capabilities: SubagentCapabilitySetV2 {
            workspace_read: true,
            workspace_write: false,
            shell: false,
            web: false,
            delegation: false,
            mcp: Vec::new(),
        },
        budgets: SubagentBudgetV2 {
            deadline_ms: 30_000,
            max_turns: 4,
            max_tool_calls: 8,
            max_output_chars: 8_000,
            max_tokens: 16_000,
            max_launches: 1,
            max_depth: 1,
            max_active: 1,
            max_queued: 1,
            max_network_operations: 1,
        },
        expires_at: 60_000,
    })
    .unwrap();

    let detachable = DetachableForegroundSubagentRun {
        run_id: "run-fg-1".to_owned(),
        group_id: "g-fg".to_owned(),
        authority: auth,
        task: SubagentTaskRequest {
            previous_run_id: None,
            role: SubagentRole::Reviewer,
            label: "Audit auth".to_owned(),
            task: "Check routes".to_owned(),
            max_turns: None,
            capabilities: None,
            model: None,
            effort: None,
            worktree: None,
            output_schema: None,
            acceptance: None,
            agent: custom_agent.as_ref().map(|a| a.name.clone()),
        },
        runtime: make_test_runtime(),
        thinking_level: "off".to_owned(),
        workspace_root: workspace_dir.to_string_lossy().into_owned(),
        has_allocated_worktree: false,
        worktree_summary: None,
        custom_agent,
        agent_refinement,
        agent_memory_prompt,
        watchdog_controller: None,
        has_upfront_background_grants: false,
        wait_for_result: Arc::new(|_| {
            Box::pin(async {
                SubagentTaskResult {
                    role: SubagentRole::Reviewer,
                    label: "Audit auth".to_owned(),
                    status: SubagentTaskStatus::Completed,
                    summary: "done".to_owned(),
                    summary_truncated: None,
                    warning: None,
                    structured_output: None,
                    structured_output_status: None,
                    structured_output_source: None,
                    output_schema_digest: None,
                    acceptance_status: None,
                    acceptance_blockers: None,
                    lsp_blocker_count: None,
                    lsp_blockers: None,
                    usage: None,
                    watchdog_status: None,
                    changed_files: None,
                }
            })
        }),
        steer: None,
        cancel: Arc::new(|_| {}),
        mark_detached: Arc::new(|_| {}),
    };

    let launched: Arc<std::sync::Mutex<Option<BackgroundSubagentLaunchInputV2>>> =
        Arc::new(std::sync::Mutex::new(None));
    let sink = Arc::clone(&launched);
    let bridge = SubagentBackgroundBridge::new(SubagentBackgroundDetachInput {
        generation_id: "gen-1".to_owned(),
        chat_id: "chat-1".to_owned(),
        workspace: workspace(&workspace_dir),
        owner_document_id: "doc-1".to_owned(),
        get_owner_document_id: None,
        generation_permission: None,
        inherited_ceiling: vec!["read_file".to_owned()],
        lsp_prepass_enabled: None,
        create_watchdog_controller: None,
        detach_foreground_run: Arc::new(move |id| (id == "run-fg-1").then(|| detachable.clone())),
        has_pending_escalation: None,
        current_workspace: None,
        validate_workspace: None,
        chat_exists: None,
        worktree_manager: None,
        worktree_record: None,
        detach_runtime_child: None,
        reattach_runtime_child: None,
        launch: Arc::new(move |payload| {
            *sink.lock().unwrap() = Some(payload);
            Box::pin(async { Ok(()) })
        }),
        is_background_enabled: Arc::new(|| true),
        is_worktree_enabled: Arc::new(|| true),
        shell_binary: None,
        store_is_v2: false,
        now: Arc::new(|| 2_000),
        random_uuid: counter_uuid(),
    });

    let detached = bridge.detach_run("run-fg-1").await.expect("detached");
    let payload = launched.lock().unwrap().clone().expect("launched");
    (detached, payload)
}

/// ts: preserves agentName, customAgentName, customAgentDigest, and customAgent across foreground-to-background detach (#158-4)
#[tokio::test]
async fn preserves_agent_name_custom_agent_name_digest_and_custom_agent_across_foreground_to_background_detach_158_4() {
    use aiden_subagent_tools::background::launch::BackgroundCustomAgent;

    let digest = "f".repeat(64);
    let custom_agent = BackgroundCustomAgent {
        name: "security-reviewer".to_owned(),
        prompt_body: "Check auth headers.".to_owned(),
        digest: digest.clone(),
    };
    let (detached, payload) = detach_foreground_run(Some(custom_agent.clone()), None, None).await;
    assert_eq!(detached.source_snapshot.agent_name.as_deref(), Some("security-reviewer"));
    assert_eq!(detached.snapshot.agent_name.as_deref(), Some("security-reviewer"));
    assert_eq!(payload.prepared.snapshot.agent_name.as_deref(), Some("security-reviewer"));
    assert_eq!(payload.prepared.custom_agent_name.as_deref(), Some("security-reviewer"));
    assert_eq!(payload.prepared.custom_agent_digest.as_deref(), Some(digest.as_str()));
    assert_eq!(payload.execution.custom_agent, Some(custom_agent));
}

/// The detach half of TS "runtime profile resolver gates agent_memory ... and preserves across
/// detach" (subagent-memory-refinements.test.ts; the resolver half is in aiden-subagents parity
/// subagent_memory_refinements.rs): `agentRefinement` and `agentMemoryPrompt` reach the
/// background execution.
#[tokio::test]
async fn detach_preserves_agent_refinement_and_agent_memory_prompt() {
    let refinement = aiden_subagents::role_catalog::SubagentRefinementPrompt {
        agent_name: "custom-coder".to_owned(),
        text: "- Verify every changed file with unit tests.".to_owned(),
    };
    let memory_prompt = "<aiden_agent_memory_x>notes</aiden_agent_memory_x>".to_owned();
    let (_, payload) = detach_foreground_run(None, Some(refinement.clone()), Some(memory_prompt.clone())).await;
    assert_eq!(payload.execution.agent_refinement, Some(refinement));
    assert_eq!(payload.execution.agent_memory_prompt, Some(memory_prompt));
}

/// ts: fails closed on background retry/resume when digest is missing or drifts and performs a single live-workspace read (#159-3)
#[tokio::test]
async fn fails_closed_on_background_retry_resume_when_digest_is_missing_or_drifts_and_performs_a_single_live_workspace_read_159_3()
 {
    use aiden_subagent_tools::background::launch::{check_custom_agent_rerun_digest, custom_agent_rerun_identity};
    use aiden_subagents::authority_v2::{
        CreateSubagentAuthorityV2Input, SubagentBudgetV2, SubagentCapabilitySetV2, create_subagent_authority_v2,
    };
    use aiden_subagents::run_store_v2::{BackgroundSubagentRunV2, parse_background_subagent_run_v2};
    use aiden_subagents::wire::{SubagentContextModeV2, SubagentExecutionModeV2};

    let root = tempfile::tempdir().unwrap();
    let profile_dir = root.path().join("profile");
    let home_dir = root.path().join("home");
    let workspace_dir = root.path().join("workspace");
    let (pd, hd) = (profile_dir.clone(), home_dir.clone());
    let service = aiden_subagents::agent_discovery::SubagentAgentsService::new(move || pd.clone(), move || hd.clone());
    let agent_md = |body: &str| {
        format!(
            "---\nname: auditor\ndescription: Audits authentication and trust boundaries.\nbaseRole: reviewer\n---\n\n{body}\n"
        )
    };
    write_and_approve_project_agent(
        &service,
        &home_dir,
        &workspace_dir,
        "auditor.md",
        &agent_md("Focus strictly on authorization checks, input validation, and TOCTOU races."),
    );
    let approved_digest =
        service.resolve_for_launch("auditor", Some(&workspace_dir)).expect("approved").definition.digest;

    let make_prior = |include_manifest_meta: bool| -> BackgroundSubagentRunV2 {
        let authority = create_subagent_authority_v2(CreateSubagentAuthorityV2Input {
            grant_id: "g-1".to_owned(),
            tree_root_id: "r-prior".to_owned(),
            run_id: "r-prior".to_owned(),
            parent_run_id: None,
            depth: 1,
            authority_revision: 1,
            generation_id: "gen-1".to_owned(),
            chat_id: "chat-1".to_owned(),
            workspace_id: "ws-1".to_owned(),
            workspace_revision: "a".repeat(64),
            owner_document_id: "doc-1".to_owned(),
            provider_fingerprint: "b".repeat(64),
            model_fingerprint: "c".repeat(64),
            context_revision: "d".repeat(64),
            execution: SubagentExecutionModeV2::Background,
            context: SubagentContextModeV2::Fresh,
            thinking_level: "off".to_owned(),
            capabilities: SubagentCapabilitySetV2 {
                workspace_read: true,
                workspace_write: false,
                shell: false,
                web: false,
                delegation: false,
                mcp: Vec::new(),
            },
            budgets: SubagentBudgetV2 {
                deadline_ms: 30_000,
                max_turns: 4,
                max_tool_calls: 8,
                max_output_chars: 8_000,
                max_tokens: 16_000,
                max_launches: 1,
                max_depth: 1,
                max_active: 1,
                max_queued: 1,
                max_network_operations: 1,
            },
            expires_at: 60_000,
        })
        .unwrap();
        let mut manifest = json!({
            "version": 2,
            "execution": "background",
            "context": "fresh",
            "reusableAuthority": false,
            "acceptedAt": 1000,
            "task": "Audit auth",
            "authority": serde_json::to_value(&authority).unwrap(),
        });
        if include_manifest_meta {
            manifest["customAgentName"] = json!("auditor");
            manifest["customAgentDigest"] = json!(approved_digest);
        }
        parse_background_subagent_run_v2(&json!({
            "version": 2,
            "manifest": manifest,
            "snapshot": {
                "version": 2, "runId": "r-prior", "groupId": "g-1", "generationId": "gen-1",
                "childId": "child-1", "chatId": "chat-1", "workspaceId": "ws-1", "depth": 1,
                "execution": "background", "context": "fresh", "authorityRevision": 1,
                "role": "reviewer", "agentName": "auditor", "label": "auditor",
                "taskPreview": "Audit auth", "state": "failed", "modelId": "gpt-4.1-mini",
                "startedAt": 1000, "updatedAt": 2000, "finishedAt": 2000, "revision": 2,
                "turns": 1, "tools": 0, "tokens": 100, "milestones": [], "warnings": [],
            },
            "events": [
                { "sequence": 1, "at": 1000, "kind": "accepted", "state": "queued" },
                { "sequence": 2, "at": 2000, "kind": "transition", "state": "failed" },
            ],
            "steering": [],
            "waitCount": 0,
            "waitedMs": 0,
        }))
        .expect("prior parses")
    };

    // The background `manage` retry / resume path: identity gate, then ONE resolve against the
    // live workspace folder (never the stale bridge path), then the digest check.
    let resolve_calls = std::sync::Mutex::new(Vec::<std::path::PathBuf>::new());
    let live_workspace_folder = workspace_dir.clone();
    let rerun = |prior: &BackgroundSubagentRunV2, verb: &str| -> Result<(), String> {
        let Some((name, digest)) = custom_agent_rerun_identity(
            prior.manifest.custom_agent_name.as_deref(),
            prior.manifest.custom_agent_digest.as_deref(),
            prior.snapshot.agent_name.as_deref(),
            verb,
        )?
        else {
            return Ok(());
        };
        resolve_calls.lock().unwrap().push(live_workspace_folder.clone());
        let resolved = service.resolve_for_launch(&name, Some(&live_workspace_folder))?;
        check_custom_agent_rerun_digest(&name, Some(&digest), &resolved.definition.digest)
    };

    // Missing manifest digest/name fails closed for BOTH retry and resume.
    let current_prior = make_prior(false);
    let err = rerun(&current_prior, "retry").expect_err("retry refused");
    assert!(err.to_lowercase().contains("incomplete"), "{err}");
    let err = rerun(&current_prior, "resume").expect_err("resume refused");
    assert!(err.to_lowercase().contains("incomplete"), "{err}");
    assert_eq!(resolve_calls.lock().unwrap().len(), 0);

    // Complete manifest metadata succeeds with a SINGLE resolveCustomAgent call against liveWorkspace.folderPath.
    let current_prior = make_prior(true);
    rerun(&current_prior, "retry").expect("retry allowed");
    assert_eq!(*resolve_calls.lock().unwrap(), vec![workspace_dir.clone()]);

    // Modifying the file on disk AND re-approving a NEW digest must still fail retry/resume of the OLD run!
    write_and_approve_project_agent(&service, &home_dir, &workspace_dir, "auditor.md", &agent_md("Updated body v2."));
    let err = rerun(&current_prior, "retry").expect_err("retry refused after drift");
    assert!(err.to_lowercase().contains("changed on disk"), "{err}");
    let err = rerun(&current_prior, "resume").expect_err("resume refused after drift");
    assert!(err.to_lowercase().contains("changed on disk"), "{err}");
}
