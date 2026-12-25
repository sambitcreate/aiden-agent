//! port-of: main/services/subagents/subagent-foreground-persistence-v2.test.ts

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_approvals::gate::GateAccess;
use aiden_core::FakeClock;
use aiden_subagents::authority_v2::{
    SubagentAuthorityV2, SubagentCapabilitySetV2, SubagentMcpDestructiveProfileV2, SubagentMcpIdempotencyProfileV2,
    SubagentMcpMutationClassificationV2, SubagentMcpMutationEffectProfileV2, SubagentMcpOpenWorldProfileV2,
    SubagentMcpScopeV2, SubagentMcpTaskSupportV2, SubagentMcpToolScopeV2, subagent_mcp_effect_profile_fingerprint_v2,
};
use aiden_subagents::contracts::{
    ParseSubagentToolRequestOptions, SubagentRequestedCapabilities, SubagentRequestedMcpScope, SubagentTaskRequest,
    effective_subagent_task_capabilities, parse_subagent_tool_request,
};
use aiden_subagents::control_v2::{SubagentControlDocumentScope, SubagentControlMainV2, SubagentControlResultV2};
use aiden_subagents::eligibility::{
    SubagentWorkspaceWriteEligibilityInput, subagent_workspace_write_allowed_for_generation,
};
use aiden_subagents::event_projector::{
    FinishSubagentRunInput, RegisterSubagentRunInput, SubagentEventProjector, SubagentEventProjectorOptions,
};
use aiden_subagents::foreground_persistence::{
    ForegroundModelIdentity, ForegroundModelMeta, ForegroundParentWorkspaceRevisionFn, ForegroundPersistenceConfig,
    ForegroundPrepareOptions, ForegroundProviderIdentity, ForegroundRunCompletion, ForegroundRuntimeIdentity,
    ForegroundSubagentPersistenceV2, ForegroundWorkspaceMeta, PrepareForegroundRunInput, PreparedForegroundRun,
    cumulative_subagent_token_budget, foreground_workspace_revision,
};
use aiden_subagents::run_store_v2::{
    SubagentManifestProvenanceV2, SubagentPrivateRunManifestV2, SubagentRunStoreSelection,
};
use aiden_subagents::wire::{
    SubagentContextModeV2, SubagentRole, SubagentRunSnapshot, SubagentRunSnapshotV1, SubagentRunSnapshotV2,
    SubagentRunState, SubagentRunStateV2,
};
use serde_json::json;

type Writes = Arc<Mutex<Vec<(SubagentRunSnapshot, Option<SubagentPrivateRunManifestV2>)>>>;

/// TS `runtime()`.
fn runtime() -> ForegroundRuntimeIdentity {
    ForegroundRuntimeIdentity {
        provider: ForegroundProviderIdentity {
            id: "provider-one".to_owned(),
            kind: "openai".to_owned(),
            label: "Provider One".to_owned(),
            base_url: "https://provider.invalid/v1".to_owned(),
            needs_key: true,
            deployment: Some("hosted".to_owned()),
            is_builtin: false,
        },
        model: ForegroundModelIdentity {
            provider: "provider-one".to_owned(),
            id: "model-one".to_owned(),
            api: "openai-completions".to_owned(),
            base_url: Some("https://provider.invalid/v1".to_owned()),
            context_window: Some(32_000),
            max_tokens: Some(8_000),
        },
    }
}

/// TS `workspace` (permission `ask`, updatedAt 2).
fn workspace(permission: &str) -> ForegroundWorkspaceMeta {
    ForegroundWorkspaceMeta {
        id: "workspace-one".to_owned(),
        folder_path: "/private/workspace".to_owned(),
        permission: permission.to_owned(),
        updated_at: 2,
    }
}

/// The live workspace revision `currentWorkspace` resolves (TS `async () => workspace`).
fn current_workspace(permission: &'static str) -> ForegroundParentWorkspaceRevisionFn {
    Arc::new(move |_parent| Box::pin(async move { Ok(Some(foreground_workspace_revision(&workspace(permission)))) }))
}

/// TS `store(selection, writes)` + `input(store)`: no approval callback, no rollouts, fixed clock
/// and UUID.
fn input(selection: SubagentRunStoreSelection, writes: Writes) -> ForegroundPersistenceConfig {
    ForegroundPersistenceConfig {
        selection,
        generation_id: "generation-one".to_owned(),
        chat_id: "chat-one".to_owned(),
        workspace: workspace("ask"),
        parent_model: ForegroundModelMeta {
            provider_id: "provider-one".to_owned(),
            model_id: "model-one".to_owned(),
            context_window: Some(32_000),
            thinking_level: "high".to_owned(),
        },
        owner_document_id: "1:2:document-one".to_owned(),
        permission: "ask".to_owned(),
        generation_permission: None,
        write_enabled: false,
        shell_enabled: false,
        shell_binary_available: false,
        web_enabled: false,
        mcp_mutations_enabled: false,
        mcp_mutation_host_available: false,
        has_approval_callback: false,
        mcp_inventory: Vec::new(),
        control: None,
        clock: Some(Arc::new(FakeClock::new(1_000))),
        on_upsert: Some(Arc::new(move |s, m| writes.lock().unwrap().push((s, m)))),
    }
}

fn persistence(config: ForegroundPersistenceConfig) -> ForegroundSubagentPersistenceV2 {
    ForegroundSubagentPersistenceV2::new(config)
        .with_runtime_identity(runtime())
        .with_random_uuid(Arc::new(|| "00000000-0000-4000-8000-000000000001".to_owned()))
}

fn writes() -> Writes {
    Arc::new(Mutex::new(Vec::new()))
}

fn task(role: SubagentRole, label: &str, text: &str, max_turns: Option<u32>) -> SubagentTaskRequest {
    SubagentTaskRequest {
        previous_run_id: None,
        role,
        label: label.to_owned(),
        task: text.to_owned(),
        max_turns,
        capabilities: None,
        model: None,
        effort: None,
        worktree: None,
        output_schema: None,
        acceptance: None,
        agent: None,
    }
}

fn caps(
    workspace_read: bool,
    workspace_write: bool,
    shell: Option<bool>,
    web: bool,
    delegate: Option<bool>,
) -> SubagentRequestedCapabilities {
    SubagentRequestedCapabilities {
        workspace_read,
        workspace_write,
        shell,
        delegate,
        web,
        mcp: Vec::new(),
        mcp_mutations: None,
    }
}

fn run(
    run_id: &str,
    group_id: &str,
    child_id: &str,
    task: SubagentTaskRequest,
    requested: Option<SubagentRequestedCapabilities>,
    context_mode: SubagentContextModeV2,
    context_revision: String,
    deadline_ms: u64,
) -> PrepareForegroundRunInput {
    PrepareForegroundRunInput {
        run_id: run_id.to_owned(),
        group_id: group_id.to_owned(),
        child_id: child_id.to_owned(),
        task,
        requested_capabilities: requested,
        context_mode,
        context_revision,
        deadline_ms,
        child_model_override: None,
    }
}

fn nested(parent: &SubagentAuthorityV2) -> ForegroundPrepareOptions {
    ForegroundPrepareOptions { parent_authority: Some(parent.clone()), ..ForegroundPrepareOptions::default() }
}

fn implementer_request() -> (SubagentTaskRequest, SubagentRequestedCapabilities) {
    let parsed = parse_subagent_tool_request(
        &json!({ "tasks": [{ "role": "implementer", "label": "Code", "task": "Update one file." }] }),
        &ParseSubagentToolRequestOptions::default(),
    )
    .unwrap();
    let task = parsed.tasks[0].clone();
    let requested = effective_subagent_task_capabilities(&parsed, &task);
    (task, requested)
}

/// TS `new SubagentEventProjector({ generationId, chatId, workspaceId, now: () => 1_000 })`.
fn projector() -> SubagentEventProjector {
    SubagentEventProjector::new(SubagentEventProjectorOptions {
        generation_id: "generation-one".to_owned(),
        chat_id: "chat-one".to_owned(),
        workspace_id: "workspace-one".to_owned(),
        persist: None,
        publish: None,
        publish_context_usage: None,
        now: Some(Arc::new(|| 1_000)),
    })
}

/// TS `projector.begin(identity, task)`.
fn begin(
    projector: &SubagentEventProjector,
    run_id: &str,
    group_id: &str,
    child_id: &str,
    task: &SubagentTaskRequest,
) -> SubagentRunSnapshotV1 {
    projector
        .register(RegisterSubagentRunInput {
            run_id: run_id.to_owned(),
            group_id: group_id.to_owned(),
            generation_id: "generation-one".to_owned(),
            child_id: child_id.to_owned(),
            chat_id: "chat-one".to_owned(),
            workspace_id: "workspace-one".to_owned(),
            role: task.role,
            label: task.label.clone(),
            task: task.task.clone(),
            model_id: "model-one".to_owned(),
            model_selection_source: None,
            context_window: None,
        })
        .unwrap()
}

/// TS `prepareSnapshot: persistence.prepare, onSnapshot: persistence.upsert` + `projector.flush()`.
async fn flush(persistence: &ForegroundSubagentPersistenceV2, snapshot: &SubagentRunSnapshotV1) {
    persistence.prepare_snapshot(snapshot).await.unwrap();
    persistence.upsert(snapshot).await.unwrap();
}

fn authority(prepared: &PreparedForegroundRun) -> SubagentAuthorityV2 {
    prepared.authority.clone().unwrap()
}

fn assert_hex64(value: &str) {
    assert!(value.len() == 64 && value.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)), "{value}");
}

/// ts: cumulative token budgets are separate from one-request context capacity
#[test]
fn cumulative_token_budgets_separate_from_context_window() {
    assert_eq!(cumulative_subagent_token_budget(Some(128_000)), 512_000);
    assert_eq!(cumulative_subagent_token_budget(Some(32_000)), 128_000);
    assert_eq!(cumulative_subagent_token_budget(Some(4_000_000)), 10_000_000);
    assert_eq!(cumulative_subagent_token_budget(None), 4_000_000);
}

/// ts: foreground authority uses a bounded explicit read-only turn budget
#[tokio::test]
async fn foreground_authority_uses_bounded_explicit_read_only_turn_budget() {
    let persistence = persistence(input(SubagentRunStoreSelection::V2, writes()));
    let prepared = persistence
        .prepare_run(run(
            "run-budget",
            "group-budget",
            "child-budget",
            task(SubagentRole::Scout, "Survey", "Survey source.", Some(72)),
            None,
            SubagentContextModeV2::Fresh,
            "a".repeat(64),
            5_000,
        ))
        .await
        .unwrap();
    assert_eq!(authority(&prepared).budgets.max_turns, 72);
    persistence.abort_preparation("run-budget").await;
}

/// ts: implementer role defaults meet parent permission and independent rollout ceilings
#[tokio::test]
async fn implementer_role_defaults_meet_parent_permission_and_rollout_ceilings() {
    let (task, requested) = implementer_request();
    for (permission, write_enabled, shell_enabled, expected_write, expected_shell) in [
        ("ask", true, true, true, true),
        ("full", true, true, true, true),
        ("ask", false, true, false, true),
        ("ask", true, false, true, false),
        ("none", true, true, false, false),
    ] {
        let mut config = input(SubagentRunStoreSelection::V2, writes());
        config.workspace = workspace(permission);
        config.permission = permission.to_owned();
        config.write_enabled = write_enabled;
        config.shell_enabled = shell_enabled;
        config.shell_binary_available = true;
        config.has_approval_callback = true;
        let persistence = persistence(config);
        let run_id = format!("run-{permission}-{write_enabled}-{shell_enabled}");
        let prepared = persistence
            .prepare_run(run(
                &run_id,
                "group",
                "child",
                task.clone(),
                Some(requested.clone()),
                SubagentContextModeV2::Fresh,
                "a".repeat(64),
                5_000,
            ))
            .await
            .unwrap();
        assert_eq!(authority(&prepared).capabilities.workspace_write, expected_write);
        assert_eq!(authority(&prepared).capabilities.shell, expected_shell);
        assert!(!authority(&prepared).capabilities.delegation);
        persistence.abort_preparation(&run_id).await;
    }
    let mut config = input(SubagentRunStoreSelection::V2, writes());
    config.workspace = workspace("full");
    config.permission = "full".to_owned();
    config.generation_permission = Some("read-only".to_owned());
    config.write_enabled = true;
    config.shell_enabled = true;
    config.shell_binary_available = true;
    config.has_approval_callback = true;
    let narrowed_turn = persistence(config);
    let prepared = narrowed_turn
        .prepare_run(run(
            "run-narrowed",
            "group",
            "child",
            task,
            Some(requested),
            SubagentContextModeV2::Fresh,
            "b".repeat(64),
            5_000,
        ))
        .await
        .unwrap();
    assert!(!authority(&prepared).capabilities.workspace_write);
    assert!(!authority(&prepared).capabilities.shell);
    narrowed_turn.abort_preparation("run-narrowed").await;
}

/// ts: a per-child model binds only runtime identity and effort under Full and Ask
#[tokio::test]
async fn per_child_model_binds_only_runtime_identity_and_effort_under_full_and_ask() {
    let (task, requested) = implementer_request();
    let parent = runtime();
    let mut other = parent.clone();
    other.provider.id = "provider-two".to_owned();
    other.provider.label = "Provider Two".to_owned();
    other.provider.deployment = Some("local".to_owned());
    other.model.id = "model-two".to_owned();
    other.model.provider = "provider-two".to_owned();
    other.model.context_window = Some(8_000);
    // TS `modelBound`: the grant without grantId, runId, provider/model fingerprints, thinking
    // level, and the maxTokens / maxActive budgets.
    let model_bound = |authority: &SubagentAuthorityV2| {
        let mut bound = serde_json::to_value(authority).unwrap();
        let map = bound.as_object_mut().unwrap();
        for key in ["grantId", "runId", "providerFingerprint", "modelFingerprint", "thinkingLevel"] {
            map.remove(key);
        }
        let budgets = map.get_mut("budgets").unwrap().as_object_mut().unwrap();
        budgets.remove("maxTokens");
        budgets.remove("maxActive");
        bound
    };
    let mut permissions_seen = std::collections::HashMap::new();
    for permission in ["ask", "full"] {
        let mut config = input(SubagentRunStoreSelection::V2, writes());
        config.workspace = workspace(permission);
        config.permission = permission.to_owned();
        config.write_enabled = true;
        config.shell_enabled = true;
        config.shell_binary_available = true;
        config.has_approval_callback = true;
        let persistence = persistence(config);
        let prepare = |run_id: String, child: Option<ForegroundRuntimeIdentity>| {
            let mut value = run(
                &run_id,
                "group",
                &format!("child-{run_id}"),
                task.clone(),
                Some(requested.clone()),
                SubagentContextModeV2::Fresh,
                "a".repeat(64),
                5_000,
            );
            value.child_model_override = child.as_ref().map(|c| ForegroundModelMeta {
                provider_id: c.provider.id.clone(),
                model_id: c.model.id.clone(),
                context_window: c.model.context_window,
                thinking_level: "low".to_owned(),
            });
            let options = ForegroundPrepareOptions { child_runtime: child, ..ForegroundPrepareOptions::default() };
            persistence.prepare_run_with_options(value, options)
        };
        let inherited = prepare(format!("run-{permission}-inherited"), None).await.unwrap();
        let overridden = prepare(format!("run-{permission}-override"), Some(other.clone())).await.unwrap();
        let before = authority(&inherited);
        let after = authority(&overridden);

        assert_eq!(model_bound(&after), model_bound(&before));
        assert_eq!(before.thinking_level, "high");
        assert_eq!(after.thinking_level, "low");
        assert_ne!(after.provider_fingerprint, before.provider_fingerprint);
        assert_ne!(after.model_fingerprint, before.model_fingerprint);
        assert_eq!(after.budgets.max_active, 1);
        assert_eq!(after.budgets.max_tokens, before.budgets.max_tokens);
        assert_eq!(after.budgets.max_tokens, cumulative_subagent_token_budget(parent.model.context_window));
        assert!(after.capabilities.workspace_write);
        assert_eq!(overridden.has_workspace_write_approval, inherited.has_workspace_write_approval);
        assert_eq!(overridden.has_shell_approval, inherited.has_shell_approval);
        assert_eq!(persistence.approvals().lock().unwrap().pending_count(), 0);
        permissions_seen.insert(permission, model_bound(&after));
        persistence.abort_preparation(&before.run_id).await;
        persistence.abort_preparation(&after.run_id).await;
    }
    // Full and Ask still differ exactly as they did before model selection existed.
    assert_ne!(permissions_seen.get("ask"), permissions_seen.get("full"));
}

/// ts: implementer tasks fail closed during V1 rollback
#[tokio::test]
async fn implementer_tasks_fail_closed_during_v1_rollback() {
    let (task, defaults) = implementer_request();
    let mut config = input(SubagentRunStoreSelection::V1, writes());
    config.workspace = workspace("full");
    config.permission = "full".to_owned();
    config.write_enabled = true;
    config.shell_enabled = true;
    config.shell_binary_available = true;
    config.has_approval_callback = true;
    let persistence = persistence(config);
    for requested in [
        // Role defaults (write + shell) and an explicitly read-only implementer.
        defaults,
        caps(true, false, Some(false), false, Some(false)),
    ] {
        let error = persistence
            .prepare_run(run(
                "run-v1-implementer",
                "group",
                "child",
                task.clone(),
                Some(requested),
                SubagentContextModeV2::Fresh,
                "c".repeat(64),
                5_000,
            ))
            .await
            .unwrap_err();
        assert!(error.contains("implementer role is unavailable during V1 rollback"), "{error}");
    }
}

/// ts: V2 authority is synchronously prepared before the first durable projector write
#[tokio::test]
async fn v2_authority_is_synchronously_prepared_before_first_durable_projector_write() {
    let writes = writes();
    let persistence = persistence(input(SubagentRunStoreSelection::V2, writes.clone()));
    let projector = projector();
    let review = task(SubagentRole::Reviewer, "Review", "Review the production lifecycle.", None);
    persistence
        .prepare_run(run(
            "run-one",
            "group-one",
            "child-one",
            review.clone(),
            None,
            SubagentContextModeV2::Fresh,
            "a".repeat(64),
            5_000,
        ))
        .await
        .unwrap();
    let begun = begin(&projector, "run-one", "group-one", "child-one", &review);
    flush(&persistence, &begun).await;

    let guard = writes.lock().unwrap().clone();
    assert_eq!(guard.len(), 1);
    let SubagentRunSnapshot::V2(snapshot) = &guard[0].0 else { panic!("expected a V2 snapshot") };
    let manifest = guard[0].1.as_ref().unwrap();
    assert_eq!(snapshot.version, 2);
    assert_eq!(snapshot.authority_revision, 1);
    assert_eq!(manifest.provenance, SubagentManifestProvenanceV2::V2Native);
    assert!(!manifest.reusable_authority);
    assert_eq!(manifest.authority.as_ref().unwrap().run_id, "run-one");
    assert_eq!(manifest.authority.as_ref().unwrap().owner_document_id, "1:2:document-one");
    assert_hex64(&manifest.authority.as_ref().unwrap().workspace_revision);
    assert_hex64(&manifest.authority.as_ref().unwrap().provider_fingerprint);
    assert_hex64(&manifest.authority.as_ref().unwrap().model_fingerprint);
    assert_eq!(
        manifest.authority.as_ref().unwrap().capabilities,
        SubagentCapabilitySetV2 {
            workspace_read: true,
            workspace_write: false,
            shell: false,
            web: false,
            delegation: false,
            mcp: Vec::new(),
        }
    );
    drop(guard);
    let current = projector.snapshots()[0].clone();
    let SubagentRunSnapshot::V2(rendered) = persistence.renderer_snapshot(&current).await else {
        panic!("expected a V2 renderer snapshot")
    };
    assert_eq!(rendered.version, 2);
    assert_eq!(rendered.context, SubagentContextModeV2::Fresh);
}

/// ts: V2 rejects projection and persistence when launch preflight did not resolve authority
#[tokio::test]
async fn v2_rejects_projection_and_persistence_when_preflight_did_not_resolve_authority() {
    let writes = writes();
    let persistence = persistence(input(SubagentRunStoreSelection::V2, writes.clone()));
    let snapshot = SubagentRunSnapshotV1 {
        version: 1,
        run_id: "run-one".to_owned(),
        group_id: "group-one".to_owned(),
        generation_id: "generation-one".to_owned(),
        child_id: "child-one".to_owned(),
        chat_id: "chat-one".to_owned(),
        workspace_id: "workspace-one".to_owned(),
        revision: 1,
        role: SubagentRole::Reviewer,
        label: "Review".to_owned(),
        task_preview: "Review lifecycle".to_owned(),
        state: SubagentRunState::Queued,
        activity: Some("Waiting for an execution slot".to_owned()),
        started_at: 1,
        updated_at: 1,
        finished_at: None,
        model_id: "model-one".to_owned(),
        provider_id: None,
        thinking_level: None,
        model_selection: None,
        turns: 0,
        tools: 0,
        tokens: 0,
        latest_text: None,
        milestones: None,
        terminal_markdown: None,
        error: None,
        warnings: Vec::new(),
        projection_notices: None,
    };

    let upsert = persistence.upsert(&snapshot).await.unwrap_err();
    assert!(upsert.contains("not resolved before launch"), "{upsert}");
    let prepare = persistence.prepare_snapshot(&snapshot).await.unwrap_err();
    assert!(prepare.contains("not resolved before projection"), "{prepare}");
    assert_eq!(writes.lock().unwrap().len(), 0);
}

/// ts: V1 rollback writes the exact legacy projection without constructing V2 authority
#[tokio::test]
async fn v1_rollback_writes_exact_legacy_projection_without_v2_authority() {
    let writes = writes();
    let persistence = persistence(input(SubagentRunStoreSelection::V1, writes.clone()));
    let projector = projector();
    let review = task(SubagentRole::Reviewer, "Review", "Review rollback.", None);
    persistence
        .prepare_run(run(
            "run-one",
            "group-one",
            "child-one",
            review.clone(),
            None,
            SubagentContextModeV2::Fresh,
            "fresh".to_owned(),
            5_000,
        ))
        .await
        .unwrap();
    let begun = begin(&projector, "run-one", "group-one", "child-one", &review);
    flush(&persistence, &begun).await;

    let guard = writes.lock().unwrap();
    assert!(matches!(&guard[0].0, SubagentRunSnapshot::V1(s) if s.version == 1));
    assert!(guard[0].1.is_none());
}

/// ts: V2 grants requested foreground write only with rollout, writable permission, and approval
#[tokio::test]
async fn v2_grants_requested_foreground_write_only_with_rollout_writable_permission_and_approval() {
    for permission in ["ask", "full"] {
        let mut config = input(SubagentRunStoreSelection::V2, writes());
        config.permission = permission.to_owned();
        config.write_enabled = true;
        config.has_approval_callback = true;
        let persistence = persistence(config);
        let prepared = persistence
            .prepare_run(run(
                &format!("run-{permission}"),
                &format!("group-{permission}"),
                &format!("child-{permission}"),
                task(SubagentRole::Reviewer, "Write", "Prepare a bounded edit.", None),
                Some(caps(true, true, None, false, None)),
                SubagentContextModeV2::Fresh,
                "d".repeat(64),
                5_000,
            ))
            .await
            .unwrap();
        assert!(authority(&prepared).capabilities.workspace_write);
        assert!(!authority(&prepared).capabilities.shell);
        assert!(!authority(&prepared).capabilities.delegation);
        // TS `prepared.prepareWorkspaceWriteApproval(...)` returns a broker.
        assert!(prepared.has_workspace_write_approval);
    }
}

/// ts: stored full workspace cannot grant write above an effective read-only parent
#[tokio::test]
async fn stored_full_workspace_cannot_grant_write_above_effective_read_only_parent() {
    let write_enabled = subagent_workspace_write_allowed_for_generation(&SubagentWorkspaceWriteEligibilityInput {
        subagents_allowed: true,
        child_write_rollout: true,
        v2_store_selected: true,
        workspace_permission: Some("full"),
        generation_permission: "read-only",
    });
    let mut config = input(SubagentRunStoreSelection::V2, writes());
    config.workspace = workspace("full");
    config.permission = "full".to_owned();
    config.write_enabled = write_enabled;
    config.has_approval_callback = true;
    let persistence = persistence(config);
    let prepared = persistence
        .prepare_run(run(
            "run-read-only-parent",
            "group-read-only-parent",
            "child-read-only-parent",
            task(SubagentRole::Reviewer, "Read", "Inspect without writing.", None),
            None,
            SubagentContextModeV2::Fresh,
            "9".repeat(64),
            5_000,
        ))
        .await
        .unwrap();
    assert!(!write_enabled);
    assert!(authority(&prepared).capabilities.workspace_read);
    assert!(!authority(&prepared).capabilities.workspace_write);
}

/// ts: write requests fail closed during flag-off and V1 rollback
#[tokio::test]
async fn write_requests_fail_closed_during_flag_off_and_v1_rollback() {
    let request = || {
        run(
            "run-write",
            "group-write",
            "child-write",
            task(SubagentRole::Reviewer, "Write", "Prepare a bounded edit.", None),
            Some(caps(true, true, None, false, None)),
            SubagentContextModeV2::Fresh,
            "e".repeat(64),
            5_000,
        )
    };
    let mut flag_off = input(SubagentRunStoreSelection::V2, writes());
    flag_off.has_approval_callback = true;
    let error = persistence(flag_off).prepare_run(request()).await.unwrap_err();
    assert!(error.contains("workspace-write capability is unavailable"), "{error}");
    let mut rollback = input(SubagentRunStoreSelection::V1, writes());
    rollback.has_approval_callback = true;
    let error = persistence(rollback).prepare_run(request()).await.unwrap_err();
    assert!(error.contains("unavailable during V1 rollback"), "{error}");
}

fn mutating_publish(schema_hash: &str) -> SubagentMcpToolScopeV2 {
    SubagentMcpToolScopeV2::Mutating {
        tool_name: "publish".to_owned(),
        schema_hash: schema_hash.to_owned(),
        effect_profile: SubagentMcpMutationEffectProfileV2 {
            classification: SubagentMcpMutationClassificationV2::DeclaredMutating,
            destructive: SubagentMcpDestructiveProfileV2::Unknown,
            idempotency: SubagentMcpIdempotencyProfileV2::NotDeclared,
            open_world: SubagentMcpOpenWorldProfileV2::Unknown,
            task_support: SubagentMcpTaskSupportV2::Forbidden,
            fingerprint: subagent_mcp_effect_profile_fingerprint_v2(
                SubagentMcpMutationClassificationV2::DeclaredMutating,
                SubagentMcpDestructiveProfileV2::Unknown,
                SubagentMcpIdempotencyProfileV2::NotDeclared,
                SubagentMcpOpenWorldProfileV2::Unknown,
                SubagentMcpTaskSupportV2::Forbidden,
            ),
        },
    }
}

/// ts: MCP mutation requests require V2, the independent rollout, approval, and a host
#[tokio::test]
async fn mcp_mutation_requests_require_v2_independent_rollout_approval_and_host() {
    let mcp_inventory = vec![SubagentMcpScopeV2 {
        server_id: "docs".to_owned(),
        connection_fingerprint: "a".repeat(64),
        tools: vec![mutating_publish(&"b".repeat(64))],
    }];
    let request = || {
        let mut requested = caps(false, false, None, false, None);
        requested.mcp_mutations =
            Some(vec![SubagentRequestedMcpScope { server_id: "docs".to_owned(), tools: vec!["publish".to_owned()] }]);
        run(
            "run-mutation",
            "group-mutation",
            "child-mutation",
            task(SubagentRole::Reviewer, "Publish", "Publish once.", None),
            Some(requested),
            SubagentContextModeV2::Fresh,
            "5".repeat(64),
            5_000,
        )
    };
    let config = |selection, enabled: bool, host: bool| {
        let mut config = input(selection, writes());
        config.mcp_inventory = mcp_inventory.clone();
        config.mcp_mutations_enabled = enabled;
        config.mcp_mutation_host_available = host;
        config.has_approval_callback = true;
        config
    };
    for candidate in [
        persistence(config(SubagentRunStoreSelection::V2, false, false)),
        persistence(config(SubagentRunStoreSelection::V2, true, false)),
    ] {
        let error = candidate.prepare_run(request()).await.unwrap_err();
        assert!(error.contains("MCP mutation capability is unavailable"), "{error}");
    }
    let error =
        persistence(config(SubagentRunStoreSelection::V1, true, true)).prepare_run(request()).await.unwrap_err();
    assert!(error.contains("unavailable during V1 rollback"), "{error}");
    let prepared = persistence(config(SubagentRunStoreSelection::V2, true, true)).prepare_run(request()).await.unwrap();
    assert!(matches!(authority(&prepared).capabilities.mcp[0].tools[0], SubagentMcpToolScopeV2::Mutating { .. }));
    // TS `typeof prepared.prepareMcpMutationApproval === "function"`.
    assert!(prepared.has_mcp_mutation_approval);
}

/// ts: write requests fail instead of downgrading without approval or writable permission
#[tokio::test]
async fn write_requests_fail_instead_of_downgrading_without_approval_or_writable_permission() {
    // TS `requestApproval: undefined | null | "allow"` all lack a callable approval.
    for (label, permission, has_approval) in [
        ("missing", "ask", false),
        ("null", "ask", false),
        ("non-function", "ask", false),
        ("permission", "none", true),
    ] {
        let mut config = input(SubagentRunStoreSelection::V2, writes());
        config.permission = permission.to_owned();
        config.write_enabled = true;
        config.has_approval_callback = has_approval;
        let error = persistence(config)
            .prepare_run(run(
                &format!("run-{label}"),
                "group-write",
                &format!("child-{permission}"),
                task(SubagentRole::Reviewer, "Write", "Prepare a bounded edit.", None),
                Some(caps(true, true, None, false, None)),
                SubagentContextModeV2::Fresh,
                "f".repeat(64),
                5_000,
            ))
            .await
            .unwrap_err();
        assert!(error.contains("workspace-write capability is unavailable"), "{label}: {error}");
    }
}

/// ts: shell requests require V2, rollout, helper, permission, and approval without downgrading
#[tokio::test]
async fn shell_requests_require_v2_rollout_helper_permission_and_approval_without_downgrading() {
    let request = || {
        run(
            "run-shell",
            "group-shell",
            "child-shell",
            task(SubagentRole::Reviewer, "Shell", "Run an approved command.", None),
            Some(caps(true, false, Some(true), false, None)),
            SubagentContextModeV2::Fresh,
            "e".repeat(64),
            5_000,
        )
    };
    for (shell_enabled, shell_binary) in [(false, false), (true, false), (true, true)] {
        let mut config = input(SubagentRunStoreSelection::V2, writes());
        config.shell_enabled = shell_enabled;
        config.shell_binary_available = shell_binary;
        let error = persistence(config).prepare_run(request()).await.unwrap_err();
        assert!(error.contains("shell capability is unavailable"), "{error}");
    }
    let ready = |selection| {
        let mut config = input(selection, writes());
        config.shell_enabled = true;
        config.shell_binary_available = true;
        config.has_approval_callback = true;
        config
    };
    let error = persistence(ready(SubagentRunStoreSelection::V1)).prepare_run(request()).await.unwrap_err();
    assert!(error.contains("unavailable during V1 rollback"), "{error}");
    let prepared = persistence(ready(SubagentRunStoreSelection::V2)).prepare_run(request()).await.unwrap();
    assert!(authority(&prepared).capabilities.shell);
    // TS `typeof prepared.prepareShellApproval === "function"`.
    assert!(prepared.has_shell_approval);
}

/// An implementer's grant covers its acceptance check too, and ends with the run.
#[tokio::test]
async fn an_implementers_shell_grant_ends_when_its_run_completes_or_is_revoked() {
    for revoke in [false, true] {
        let mut config = input(SubagentRunStoreSelection::V2, writes());
        config.shell_enabled = true;
        config.shell_binary_available = true;
        config.has_approval_callback = true;
        let persistence = persistence(config);
        let implementer = task(SubagentRole::Implementer, "Make it", "Run an approved command.", None);
        let capabilities = Some(caps(true, false, Some(true), false, None));
        let request = run(
            "run-one",
            "group-one",
            "child-one",
            implementer,
            capabilities,
            SubagentContextModeV2::Fresh,
            "e".repeat(64),
            5_000,
        );
        let prepared = persistence.prepare_run(request).await.unwrap();
        let owner = authority(&prepared);
        let grant = persistence.implementer_shell_grant("run-one", "ask").unwrap();
        assert!(grant.ensure_sync(&owner, GateAccess::Ask, || Ok(true)));
        let shared = persistence.shell_grant_for("run-one").unwrap();
        assert!(shared.valid(&owner, GateAccess::Ask));
        if revoke {
            persistence.revoke_run("run-one");
        } else {
            persistence.complete_run("run-one", None).await;
        }
        assert!(!shared.valid(&owner, GateAccess::Ask));
    }
}

/// ts: control snapshots reuse immutable authority and settle canonical persistence before acknowledgement
#[tokio::test]
async fn control_snapshots_reuse_immutable_authority_and_settle_canonical_persistence() {
    let writes = writes();
    let persistence = persistence(input(SubagentRunStoreSelection::V2, writes.clone()));
    let review = task(SubagentRole::Reviewer, "Review", "Review control.", None);
    persistence
        .prepare_run(run(
            "run-one",
            "group-one",
            "child-one",
            review.clone(),
            None,
            SubagentContextModeV2::Fork,
            "b".repeat(64),
            4_000,
        ))
        .await
        .unwrap();
    let projector = projector();
    let begun = begin(&projector, "run-one", "group-one", "child-one", &review);
    flush(&persistence, &begun).await;
    let SubagentRunSnapshot::V2(queued) = writes.lock().unwrap()[0].0.clone() else { panic!("expected V2") };
    let stopped = SubagentRunSnapshotV2 {
        revision: 2,
        state: SubagentRunStateV2::Stopped,
        activity: None,
        updated_at: 1_001,
        finished_at: Some(1_001),
        ..*queued
    };

    let projection = persistence.project_control_snapshot(&stopped).await.unwrap();
    assert_eq!(projection.version, 1);
    assert_eq!(projection.state, SubagentRunState::Interrupted);
    persistence.flush_control_persistence().await;

    let guard = writes.lock().unwrap();
    assert_eq!(guard.len(), 2);
    assert_eq!(guard[0].1.as_ref().unwrap().authority, guard[1].1.as_ref().unwrap().authority);
    assert_eq!(guard[1].1.as_ref().unwrap().authority.as_ref().unwrap().context, SubagentContextModeV2::Fork);
}

/// ts: production registration makes stop durable, renderer-safe, and immune to late telemetry
#[tokio::test]
async fn production_registration_makes_stop_durable_renderer_safe_and_immune_to_late_telemetry() {
    let writes = writes();
    let controls = Arc::new(SubagentControlMainV2::new(Some(Arc::new(FakeClock::new(1_001))), None));
    let mut config = input(SubagentRunStoreSelection::V2, writes.clone());
    config.control = Some(Arc::clone(&controls));
    let persistence = persistence(config);
    let projector = projector();
    let stopped = Arc::new(AtomicUsize::new(0));
    let control_snapshots = Arc::new(Mutex::new(Vec::new()));
    let review = task(SubagentRole::Reviewer, "Review", "Review production stop.", None);
    let prepared_stop = Arc::clone(&stopped);
    let sink = Arc::clone(&control_snapshots);
    persistence
        .prepare_run_with_options(
            run(
                "run-one",
                "group-one",
                "child-one",
                review.clone(),
                None,
                SubagentContextModeV2::Fresh,
                "c".repeat(64),
                5_000,
            ),
            ForegroundPrepareOptions {
                stop: Some(Arc::new(move || {
                    prepared_stop.fetch_add(1, Ordering::SeqCst);
                })),
                on_stopped_snapshot: Some(Arc::new(move |snapshot| sink.lock().unwrap().push(snapshot))),
                ..ForegroundPrepareOptions::default()
            },
        )
        .await
        .unwrap();
    let begun = begin(&projector, "run-one", "group-one", "child-one", &review);
    flush(&persistence, &begun).await;
    let starting = projector.mark_starting("run-one").unwrap();
    flush(&persistence, &starting).await;

    let result = controls
        .execute_for_document(
            &SubagentControlDocumentScope {
                chat_id: "chat-one".to_owned(),
                workspace_id: "workspace-one".to_owned(),
                owner_document_id: "1:2:document-one".to_owned(),
            },
            &json!({ "version": 2, "action": "stop", "runId": "run-one" }),
        )
        .await
        .unwrap();
    // TS `onSnapshot`: the stopped transition reaches the projector, settles durably, and is
    // delivered renderer-safe.
    let mut delivered: Vec<SubagentRunSnapshotV1> = Vec::new();
    let controls = control_snapshots.lock().unwrap().clone();
    for control in controls {
        projector.apply_control_snapshot(&control);
        delivered.push(persistence.project_control_snapshot(&control).await.unwrap());
    }
    persistence.flush_control_persistence().await;

    assert!(matches!(result, SubagentControlResultV2::Stop { .. }));
    assert_eq!(stopped.load(Ordering::SeqCst), 1);
    assert_eq!(persistence.complete_run("run-one", None).await, ForegroundRunCompletion::Stopped);
    let late_running = projector.mark_running("run-one");
    let late_finish = projector.finish(FinishSubagentRunInput {
        run_id: "run-one".to_owned(),
        state: SubagentRunState::Completed,
        report: Some("Late completion.".to_owned()),
        error: None,
        warnings: Vec::new(),
        turns: None,
        tools: None,
        tokens: None,
        report_truncated: false,
    });
    for late in [late_running, late_finish].into_iter().flatten() {
        drop(persistence.upsert(&late).await);
    }

    assert_eq!(projector.snapshots()[0].state, SubagentRunState::Interrupted);
    assert_eq!(delivered.last().map(|s| s.state), Some(SubagentRunState::Interrupted));
    let guard = writes.lock().unwrap();
    let SubagentRunSnapshot::V2(last) = &guard.last().unwrap().0 else { panic!("expected V2") };
    assert_eq!(last.state, SubagentRunStateV2::Stopped);
}

/// ts: Phase 6B mints one fresh depth-2 authority from an exact live parent and persists lineage
#[tokio::test]
async fn phase_6b_mints_fresh_depth_2_authority_from_exact_live_parent_and_persists_lineage() {
    let writes = writes();
    let persistence = persistence(input(SubagentRunStoreSelection::V2, writes.clone()))
        .with_delegation_enabled(true)
        .with_parent_workspace_revision(current_workspace("ask"));
    let parent = persistence
        .prepare_run(run(
            "run-parent",
            "group-tree",
            "child-parent",
            task(SubagentRole::Planner, "Plan", "Plan and delegate one bounded check.", None),
            Some(caps(true, false, None, false, Some(true))),
            SubagentContextModeV2::Fresh,
            "1".repeat(64),
            5_000,
        ))
        .await
        .unwrap();
    let parent_authority = authority(&parent);
    assert_eq!(parent_authority.depth, 1);
    assert!(parent_authority.capabilities.delegation);

    let check = task(SubagentRole::Scout, "Check", "Check one narrow fact.", Some(72));
    let nested_run = persistence
        .prepare_run_with_options(
            run(
                "run-nested",
                "group-tree",
                "child-nested",
                check.clone(),
                Some(caps(true, false, None, false, Some(false))),
                SubagentContextModeV2::Fresh,
                "2".repeat(64),
                4_000,
            ),
            nested(&parent_authority),
        )
        .await
        .unwrap();
    let nested_authority = authority(&nested_run);
    assert_eq!(nested_authority.depth, 2);
    assert_eq!(nested_authority.budgets.max_turns, parent_authority.budgets.max_turns);
    assert_eq!(nested_authority.parent_run_id.as_deref(), Some("run-parent"));
    assert_eq!(nested_authority.tree_root_id, parent_authority.tree_root_id);
    assert!(!nested_authority.capabilities.delegation);

    let projector = projector();
    let begun = begin(&projector, "run-nested", "group-tree", "child-nested", &check);
    flush(&persistence, &begun).await;
    {
        let guard = writes.lock().unwrap();
        let SubagentRunSnapshot::V2(snapshot) = &guard[0].0 else { panic!("expected V2") };
        assert_eq!(snapshot.parent_run_id.as_deref(), Some("run-parent"));
        assert_eq!(
            guard[0].1.as_ref().unwrap().authority.as_ref().unwrap().parent_run_id.as_deref(),
            Some("run-parent")
        );
    }

    let nested_fork = persistence
        .prepare_run_with_options(
            run(
                "run-fork",
                "group-tree",
                "child-fork",
                task(SubagentRole::Scout, "Fork", "Attempt a nested fork.", None),
                None,
                SubagentContextModeV2::Fork,
                "3".repeat(64),
                4_000,
            ),
            nested(&parent_authority),
        )
        .await
        .unwrap();
    let fork_authority = authority(&nested_fork);
    assert_eq!(fork_authority.context, SubagentContextModeV2::Fork);
    assert_eq!(fork_authority.context_revision, "3".repeat(64));
    assert_eq!(fork_authority.parent_run_id.as_deref(), Some(parent_authority.run_id.as_str()));
    assert_eq!(fork_authority.workspace_id, parent_authority.workspace_id);
    assert_eq!(fork_authority.workspace_revision, parent_authority.workspace_revision);
    persistence.complete_run("run-fork", None).await;
    persistence.complete_run("run-parent", None).await;
    let error = persistence
        .prepare_run_with_options(
            run(
                "run-stale",
                "group-tree",
                "child-stale",
                task(SubagentRole::Scout, "Stale", "Attempt stale delegation.", None),
                None,
                SubagentContextModeV2::Fresh,
                "4".repeat(64),
                4_000,
            ),
            nested(&parent_authority),
        )
        .await
        .unwrap_err();
    assert!(error.contains("stale, revoked, or ineligible"), "{error}");
}

/// ts: Phase 6B rejects every nested capability escalation instead of silently downgrading
#[tokio::test]
async fn phase_6b_rejects_every_nested_capability_escalation_instead_of_silently_downgrading() {
    let mcp_inventory = vec![SubagentMcpScopeV2 {
        server_id: "docs".to_owned(),
        connection_fingerprint: "a".repeat(64),
        tools: vec![
            SubagentMcpToolScopeV2::Read { tool_name: "read".to_owned(), schema_hash: "b".repeat(64) },
            mutating_publish(&"c".repeat(64)),
        ],
    }];
    let mut config = input(SubagentRunStoreSelection::V2, writes());
    config.write_enabled = true;
    config.shell_enabled = true;
    config.shell_binary_available = true;
    config.web_enabled = true;
    config.mcp_inventory = mcp_inventory;
    config.mcp_mutations_enabled = true;
    config.mcp_mutation_host_available = true;
    config.has_approval_callback = true;
    let persistence =
        persistence(config).with_delegation_enabled(true).with_parent_workspace_revision(current_workspace("ask"));
    let parent = persistence
        .prepare_run(run(
            "run-narrow-parent",
            "group-narrow",
            "child-parent",
            task(SubagentRole::Planner, "Delegate", "Delegate without data authority.", None),
            Some(caps(false, false, Some(false), false, Some(true))),
            SubagentContextModeV2::Fresh,
            "5".repeat(64),
            5_000,
        ))
        .await
        .unwrap();
    let parent_authority = authority(&parent);
    let mut read_mcp = caps(false, false, Some(false), false, None);
    read_mcp.mcp = vec![SubagentRequestedMcpScope { server_id: "docs".to_owned(), tools: vec!["read".to_owned()] }];
    let mut mutation_mcp = caps(false, false, Some(false), false, None);
    mutation_mcp.mcp_mutations =
        Some(vec![SubagentRequestedMcpScope { server_id: "docs".to_owned(), tools: vec!["publish".to_owned()] }]);
    let escalations = [
        caps(true, false, Some(false), false, None),
        caps(false, true, Some(false), false, None),
        caps(false, false, Some(true), false, None),
        caps(false, false, Some(false), true, None),
        read_mcp,
        mutation_mcp,
    ];
    for (index, requested) in escalations.into_iter().enumerate() {
        let error = persistence
            .prepare_run_with_options(
                run(
                    &format!("run-escalation-{index}"),
                    "group-narrow",
                    &format!("child-escalation-{index}"),
                    task(SubagentRole::Scout, &format!("Escalation {index}"), "Attempt widening.", None),
                    Some(requested),
                    SubagentContextModeV2::Fresh,
                    "6".repeat(64),
                    4_000,
                ),
                nested(&parent_authority),
            )
            .await
            .unwrap_err();
        assert!(error.contains("cannot widen its parent capability ceiling"), "{index}: {error}");
    }
}

/// ts: V2 grants retry random identities that accidentally match encoded private text
#[tokio::test]
async fn v2_grants_retry_random_identities_that_accidentally_match_encoded_private_text() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    let persistence =
        persistence(input(SubagentRunStoreSelection::V2, writes())).with_random_uuid(Arc::new(move || {
            if counter.fetch_add(1, Ordering::SeqCst) == 0 {
                "69462a29-f592-481f-a81d-60527d897e4e".to_owned()
            } else {
                "00000000-0000-4000-8000-000000000001".to_owned()
            }
        }));
    let prepared = persistence
        .prepare_run(run(
            "run-one",
            "group-one",
            "child-one",
            task(SubagentRole::Scout, "Scout", "Inspect", None),
            None,
            SubagentContextModeV2::Fresh,
            "a".repeat(64),
            5_000,
        ))
        .await
        .unwrap();
    assert_eq!(authority(&prepared).grant_id, "grant-00000000-0000-4000-8000-000000000001");
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}
