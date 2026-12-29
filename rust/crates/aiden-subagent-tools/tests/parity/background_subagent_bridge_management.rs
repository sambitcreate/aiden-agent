//! port-of: main/services/subagents/background-subagent-notices-and-actions.test.ts
//!
//! The supervisor + background bridge case: a real `SubagentSupervisor` whose background launch
//! and management go through the crate's `SubagentBackgroundBridge` (`launch_background_batch` /
//! `manage`), over the real background coordinator and lifecycle (TS
//! `createBackgroundSubagentRuntimeV2`) and real `BackgroundSubagentNotices`. As in TS, only the
//! child itself (`runChild`) is the test's.

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_subagent_tools::background::bridge::{
    BackgroundBridgeManagement, CoordinatorBackgroundBridgeRuntime, DefaultBackgroundTaskLauncher,
    DefaultBackgroundTaskLauncherInput,
};
use aiden_subagent_tools::background::detach::{
    DetachableForegroundSubagentRun, SubagentBackgroundBridge, SubagentBackgroundDetachInput,
};
use aiden_subagent_tools::background::launch::{
    BackgroundLaunchFn, BackgroundSubagentLaunchInputV2, LiveSubagentWorkspace, ResolvedSubagentModel,
    ResolvedSubagentModelRuntime, ResolvedSubagentProvider,
};
use aiden_subagent_tools::background::retry_resume::BackgroundRunScope;
use aiden_subagents::authority_v2::{
    CreateSubagentAuthorityV2Input, SubagentAuthorityV2, SubagentBudgetV2, SubagentCapabilitySetV2,
    create_subagent_authority_v2,
};
use aiden_subagents::background_runtime::{
    AcceptBackgroundRunInput, BackgroundChildCompletion, BackgroundChildDriver, BackgroundLifecycleHooks,
    BackgroundManifestMetadata, BackgroundSubagentCoordinatorV2, BackgroundSubagentLifecycleV2,
    BackgroundSubagentNotices, MemoryBackgroundSubagentStore, NoticePostOutcome, NoticePoster, SubagentNoticePayload,
};
use aiden_subagents::capability_profile::SUBAGENT_READ_TOOL_NAMES;
use aiden_subagents::contracts::{
    SubagentManagementToolAction, SubagentTaskRequest, SubagentTaskResult, SubagentTaskStatus, SubagentToolRequest,
};
use aiden_subagents::run_store_v2::BackgroundSubagentRunV2;
use aiden_subagents::supervisor::{
    BoxFuture, SubagentSupervisor, SubagentSupervisorConfig, SupervisorChildInput, SupervisorHooks, SupervisorPolicy,
};
use aiden_subagents::wire::{SubagentContextModeV2, SubagentExecutionModeV2, SubagentRole, SubagentRunStateV2};
use futures_util::FutureExt;
use regex::Regex;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

const TEST_SHA_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const TEST_SHA_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const TEST_SHA_C: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";

fn base_workspace() -> LiveSubagentWorkspace {
    LiveSubagentWorkspace {
        id: "ws-a2b-1".to_owned(),
        name: "Test Workspace".to_owned(),
        folder_path: Some("/tmp/aiden-a2b-test-workspace".to_owned()),
        permission: "full".to_owned(),
        managed_worktree: None,
        created_at: 1_000,
        updated_at: 1_000,
    }
}

/// TS `FAKE_RUNTIME`.
fn fake_runtime() -> ResolvedSubagentModelRuntime {
    ResolvedSubagentModelRuntime {
        provider: ResolvedSubagentProvider {
            id: "anthropic".to_owned(),
            label: "Anthropic".to_owned(),
            deployment: Some("hosted".to_owned()),
            ..ResolvedSubagentProvider::default()
        },
        model: ResolvedSubagentModel {
            id: "claude-sonnet-4-5".to_owned(),
            provider: "anthropic".to_owned(),
            api: "anthropic-messages".to_owned(),
            context_window: Some(200_000),
            ..ResolvedSubagentModel::default()
        },
    }
}

struct AuthorityOverrides {
    execution: SubagentExecutionModeV2,
    context: SubagentContextModeV2,
    expires_at: i64,
    workspace_write: bool,
}

/// TS `makeAuthority(runId, overrides)`.
fn make_authority(run_id: &str, o: AuthorityOverrides) -> SubagentAuthorityV2 {
    create_subagent_authority_v2(CreateSubagentAuthorityV2Input {
        grant_id: format!("grant-{run_id}"),
        tree_root_id: run_id.to_owned(),
        run_id: run_id.to_owned(),
        parent_run_id: None,
        depth: 1,
        authority_revision: 1,
        generation_id: "gen-a2b-1".to_owned(),
        chat_id: "chat-a2b-1".to_owned(),
        workspace_id: "ws-a2b-1".to_owned(),
        workspace_revision: TEST_SHA_A.to_owned(),
        owner_document_id: "1:1:doc-a2b".to_owned(),
        provider_fingerprint: TEST_SHA_A.to_owned(),
        model_fingerprint: TEST_SHA_B.to_owned(),
        context_revision: TEST_SHA_C.to_owned(),
        execution: o.execution,
        context: o.context,
        thinking_level: "off".to_owned(),
        capabilities: SubagentCapabilitySetV2 {
            workspace_read: true,
            workspace_write: o.workspace_write,
            shell: false,
            web: false,
            delegation: false,
            mcp: Vec::new(),
        },
        budgets: SubagentBudgetV2 {
            max_depth: 2,
            max_launches: 8,
            max_active: 4,
            max_queued: 32,
            max_tokens: 200_000,
            max_tool_calls: 24,
            max_turns: 24,
            max_output_chars: 24_000,
            max_network_operations: 16,
            deadline_ms: 600_000,
        },
        expires_at: o.expires_at,
    })
    .unwrap()
}

fn task(role: SubagentRole, label: &str, text: &str) -> SubagentTaskRequest {
    SubagentTaskRequest {
        previous_run_id: None,
        role,
        label: label.to_owned(),
        task: text.to_owned(),
        max_turns: None,
        capabilities: None,
        model: None,
        effort: None,
        worktree: None,
        output_schema: None,
        acceptance: None,
        agent: None,
    }
}

fn result(role: SubagentRole, label: &str, summary: &str) -> SubagentTaskResult {
    SubagentTaskResult {
        role,
        label: label.to_owned(),
        status: SubagentTaskStatus::Completed,
        summary: summary.to_owned(),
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
}

/// TS `now: () => ++clock` as the runtime's clock.
struct TickingClock(Arc<AtomicI64>);

impl aiden_core::Clock for TickingClock {
    fn now_ms(&self) -> i64 {
        self.0.fetch_add(1, Ordering::SeqCst) + 1
    }

    fn monotonic(&self) -> Duration {
        Duration::from_millis(u64::try_from(self.0.load(Ordering::SeqCst)).unwrap_or(0))
    }
}

type SafeBoundary = Arc<dyn Fn() -> futures_util::future::BoxFuture<'static, ()> + Send + Sync>;

/// TS `createBackgroundSubagentRuntimeV2({ runChild })`'s child: the test's `runChild`, or the
/// adopted foreground child of a detached run (`detachedRunner`).
#[derive(Default)]
struct TestChildDriver {
    launches: Mutex<HashMap<String, BackgroundSubagentLaunchInputV2>>,
    child_tasks_observed: Mutex<HashMap<String, String>>,
    child_steers: Mutex<Vec<(String, String)>>,
    release_hold: Mutex<HashMap<String, CancellationToken>>,
    hold_safe_boundary: Mutex<Option<SafeBoundary>>,
    settled: Arc<Notify>,
    notices: Mutex<Option<Arc<BackgroundSubagentNotices>>>,
}

impl BackgroundChildDriver for TestChildDriver {
    fn create_child(&self, run: &BackgroundSubagentRunV2) -> Result<(), String> {
        self.release_hold.lock().unwrap().insert(run.snapshot.run_id.clone(), CancellationToken::new());
        Ok(())
    }

    fn start_child<'a>(
        &'a self,
        run: BackgroundSubagentRunV2,
        full_task: String,
        safe_boundary: SafeBoundary,
    ) -> BoxFuture<'a, Result<BackgroundChildCompletion, String>> {
        Box::pin(async move {
            let run_id = run.snapshot.run_id.clone();
            let launch = self.launches.lock().unwrap().get(&run_id).cloned();
            if let Some(detached) = launch.as_ref().and_then(|l| l.execution.detached_runner.clone()) {
                let outcome = (detached.wait_for_result)(CancellationToken::new()).await;
                return Ok(BackgroundChildCompletion::new(SubagentRunStateV2::Completed, Some(outcome.summary)));
            }
            self.child_tasks_observed.lock().unwrap().insert(run_id.clone(), full_task);
            let release = self.release_hold.lock().unwrap().get(&run_id).cloned().unwrap_or_default();
            if run.snapshot.label == "Holdable" {
                *self.hold_safe_boundary.lock().unwrap() = Some(safe_boundary);
                release.cancelled().await;
            }
            let state =
                if release.is_cancelled() { SubagentRunStateV2::Interrupted } else { SubagentRunStateV2::Completed };
            Ok(BackgroundChildCompletion::new(state, Some(format!("Result for {}", run.snapshot.label))))
        })
    }

    fn deliver_steer(&self, run_id: &str, instruction: &str) {
        self.child_steers.lock().unwrap().push((run_id.to_owned(), instruction.to_owned()));
    }

    fn stop_child(&self, run_id: &str, _reason: &str) {
        if let Some(release) = self.release_hold.lock().unwrap().get(run_id) {
            release.cancel();
        }
    }

    fn on_terminal(&self, run: &BackgroundSubagentRunV2) {
        // TS `runtime.onTerminal((run) => notices.onTerminal(run))` (its timer is a no-op).
        if let Some(notices) = self.notices.lock().unwrap().clone() {
            let run = run.clone();
            drop(tokio::spawn(async move { notices.on_terminal(&run).await }));
        }
        self.settled.notify_waiters();
    }

    fn on_needs_attention(&self, _run: &BackgroundSubagentRunV2) {
        self.settled.notify_waiters();
    }
}

struct RecordingPoster(Arc<Mutex<Vec<SubagentNoticePayload>>>);

impl NoticePoster for RecordingPoster {
    fn post<'a>(
        &'a self,
        payload: SubagentNoticePayload,
    ) -> aiden_subagents::background_runtime::BoxFuture<'a, NoticePostOutcome> {
        self.0.lock().unwrap().push(payload);
        Box::pin(async { NoticePostOutcome::Woke })
    }
}

/// TS `runtime.launch(input)`: accepted by the coordinator with the prepared manifest digests.
fn coordinator_launch(
    coordinator: Arc<BackgroundSubagentCoordinatorV2>,
    driver: Arc<TestChildDriver>,
) -> BackgroundLaunchFn {
    Arc::new(move |input: BackgroundSubagentLaunchInputV2| {
        let coordinator = Arc::clone(&coordinator);
        let driver = Arc::clone(&driver);
        Box::pin(async move {
            let run_id = input.prepared.snapshot.run_id.clone();
            let accept = AcceptBackgroundRunInput {
                authority: input.prepared.authority.clone(),
                snapshot: input.prepared.snapshot.clone(),
                task: input.prepared.task.clone(),
                group_id: Some(input.prepared.group_id.clone()),
                resumed_from_run_id: input.prepared.resumed_from_run_id.clone(),
            };
            let metadata = BackgroundManifestMetadata {
                output_schema_digest: input.prepared.output_schema_digest.clone(),
                acceptance_policy_digest: input.prepared.acceptance_policy_digest.clone(),
                custom_agent_name: input.prepared.custom_agent_name.clone(),
                custom_agent_digest: input.prepared.custom_agent_digest.clone(),
            };
            driver.launches.lock().unwrap().insert(run_id, input);
            coordinator.launch_with_manifest(accept, metadata).await.map(|_| ())
        })
    })
}

type DetachCandidate = Arc<Mutex<Option<DetachableForegroundSubagentRun>>>;

struct BridgeParams {
    generation_id: &'static str,
    owner_document_id: &'static str,
    workspace: LiveSubagentWorkspace,
    current_workspace: Arc<dyn Fn() -> Option<LiveSubagentWorkspace> + Send + Sync>,
    chat_exists: Arc<dyn Fn() -> bool + Send + Sync>,
    detach_candidate: DetachCandidate,
    runtime_detached: Arc<Mutex<Vec<String>>>,
    with_detach_runtime_child: bool,
    notices: Option<Arc<BackgroundSubagentNotices>>,
    read_prior_transcript: bool,
}

/// TS `createSubagentBackgroundBridge({...})`.
fn create_bridge(
    p: BridgeParams,
    lifecycle: &Arc<BackgroundSubagentLifecycleV2>,
    coordinator: &Arc<BackgroundSubagentCoordinatorV2>,
    driver: &Arc<TestChildDriver>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    random_uuid: Arc<dyn Fn() -> String + Send + Sync>,
) -> SubagentBackgroundBridge {
    let launch = coordinator_launch(Arc::clone(coordinator), Arc::clone(driver));
    let ceiling: Vec<String> = SUBAGENT_READ_TOOL_NAMES.iter().map(|s| (*s).to_owned()).collect();
    let current_workspace = p.current_workspace;
    let chat_exists = p.chat_exists;
    let detach_candidate = p.detach_candidate;
    let runtime_detached = p.runtime_detached;
    let bridge = SubagentBackgroundBridge::new(SubagentBackgroundDetachInput {
        generation_id: p.generation_id.to_owned(),
        chat_id: "chat-a2b-1".to_owned(),
        workspace: p.workspace.clone(),
        owner_document_id: p.owner_document_id.to_owned(),
        get_owner_document_id: None,
        generation_permission: None,
        inherited_ceiling: ceiling.clone(),
        lsp_prepass_enabled: None,
        create_watchdog_controller: None,
        detach_foreground_run: Arc::new(move |run_id: &str| {
            detach_candidate.lock().unwrap().clone().filter(|candidate| candidate.run_id == run_id)
        }),
        has_pending_escalation: None,
        current_workspace: Some(Arc::new(move |_id: String| {
            let current = current_workspace();
            async move { current }.boxed()
        })),
        validate_workspace: Some(Arc::new(|_ws| async { Ok(()) }.boxed())),
        chat_exists: Some(Arc::new(move |_chat: String| {
            let exists = chat_exists();
            async move { exists }.boxed()
        })),
        worktree_manager: None,
        worktree_record: None,
        detach_runtime_child: p.with_detach_runtime_child.then(|| {
            Arc::new(move |_scope: &BackgroundRunScope, run_id: &str| {
                runtime_detached.lock().unwrap().push(run_id.to_owned());
                true
            }) as Arc<dyn Fn(&BackgroundRunScope, &str) -> bool + Send + Sync>
        }),
        reattach_runtime_child: None,
        launch: Arc::clone(&launch),
        is_background_enabled: Arc::new(|| true),
        is_worktree_enabled: Arc::new(|| false),
        shell_binary: None,
        store_is_v2: false,
        now: Arc::clone(&now),
        random_uuid: Arc::clone(&random_uuid),
    });
    let launcher = DefaultBackgroundTaskLauncher::new(DefaultBackgroundTaskLauncherInput {
        generation_id: p.generation_id.to_owned(),
        chat_id: "chat-a2b-1".to_owned(),
        owner_document_id: p.owner_document_id.to_owned(),
        get_owner_document_id: None,
        generation_permission: None,
        runtime: fake_runtime(),
        thinking_level: "off".to_owned(),
        inherited_ceiling: ceiling,
        write_enabled: false,
        file_mutator_binary: None,
        web_enabled: false,
        shell_enabled: false,
        shell_binary: None,
        mcp_inventory: Vec::new(),
        mcp_mutations_enabled: false,
        request_approval: None,
        worktree_manager: None,
        is_worktree_enabled: Arc::new(|| false),
        store_is_v2: false,
        launch,
        now,
        random_uuid,
    });
    bridge.with_management(BackgroundBridgeManagement {
        runtime: Arc::new(CoordinatorBackgroundBridgeRuntime {
            lifecycle: Arc::clone(lifecycle),
            coordinator: Arc::clone(coordinator),
            settled: Arc::clone(&driver.settled),
            output_schemas: None,
        }),
        notices: p.notices,
        launcher: Arc::new(launcher),
        read_prior_transcript: p.read_prior_transcript.then(|| {
            Arc::new(|run_id: String| {
                async move {
                    Some(format!("Prior transcript for {run_id} with sk-ant-api03-secretvalue1234567890abcdef"))
                }
                .boxed()
            })
                as Arc<dyn Fn(String) -> futures_util::future::BoxFuture<'static, Option<String>> + Send + Sync>
        }),
        structured_output_enabled: Arc::new(|| true),
        acceptance_gates_enabled: Arc::new(|| true),
        custom_agents_available: Arc::new(|| false),
    })
}

/// The supervisor's hooks: background launch and management through the bridge, foreground
/// children through the test's `runChild`.
struct BridgeHooks {
    bridge: SubagentBackgroundBridge,
    foreground_calls: Arc<Mutex<Vec<String>>>,
}

impl SupervisorHooks for BridgeHooks {
    fn launch_background_batch<'a>(&'a self, request: SubagentToolRequest) -> BoxFuture<'a, Result<String, String>> {
        Box::pin(self.bridge.launch_background_batch(request))
    }

    fn manage_action<'a>(
        &'a self,
        action: SubagentManagementToolAction,
        signal: Option<CancellationToken>,
    ) -> BoxFuture<'a, Result<String, String>> {
        Box::pin(self.bridge.manage(action, signal))
    }

    fn run_child<'a>(&'a self, input: SupervisorChildInput) -> BoxFuture<'a, Result<SubagentTaskResult, String>> {
        self.foreground_calls.lock().unwrap().push(input.request.label.clone());
        Box::pin(async move {
            Ok(result(input.request.role, &input.request.label, &format!("Foreground {}", input.request.label)))
        })
    }
}

fn tool_request(
    context: SubagentContextModeV2,
    execution: Option<SubagentExecutionModeV2>,
    t: SubagentTaskRequest,
) -> SubagentToolRequest {
    SubagentToolRequest { context, fork_mode: None, execution, capabilities: None, tasks: vec![t] }
}

fn detach_candidate(
    run_id: &str,
    group_id: &str,
    authority: SubagentAuthorityV2,
    t: SubagentTaskRequest,
    has_upfront_background_grants: bool,
    child: tokio::sync::watch::Receiver<Option<SubagentTaskResult>>,
    mark_detached: Arc<dyn Fn(&str) + Send + Sync>,
) -> DetachableForegroundSubagentRun {
    DetachableForegroundSubagentRun {
        run_id: run_id.to_owned(),
        group_id: group_id.to_owned(),
        authority,
        task: t,
        runtime: fake_runtime(),
        thinking_level: "off".to_owned(),
        workspace_root: "/tmp/aiden-a2b-test-workspace".to_owned(),
        has_allocated_worktree: false,
        worktree_summary: None,
        custom_agent: None,
        agent_refinement: None,
        agent_memory_prompt: None,
        watchdog_controller: None,
        has_upfront_background_grants,
        wait_for_result: Arc::new(move |_signal| {
            let mut child = child.clone();
            async move {
                let settled = child.wait_for(Option::is_some).await.map(|r| r.clone()).ok().flatten();
                settled.unwrap_or_else(|| result(SubagentRole::Scout, "Detached", ""))
            }
            .boxed()
        }),
        steer: None,
        cancel: Arc::new(|_| {}),
        mark_detached,
    }
}

async fn runs_for_chat(lifecycle: &BackgroundSubagentLifecycleV2) -> Vec<BackgroundSubagentRunV2> {
    let mut runs: Vec<_> =
        lifecycle.list().await.unwrap().into_iter().filter(|r| r.snapshot.chat_id == "chat-a2b-1").collect();
    runs.sort_by_key(|r| r.snapshot.started_at);
    runs
}

fn matches(pattern: &str, text: &str) -> bool {
    Regex::new(pattern).unwrap().is_match(text)
}

/// ts: SubagentSupervisor + SubagentBackgroundBridge default to background, support status/wait/stop/steer/retry/resume with fresh authority, and enforce detach invariants
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn supervisor_and_background_bridge_default_to_background_and_manage_runs() {
    let clock = Arc::new(AtomicI64::new(10_000));
    let uuid_counter = Arc::new(AtomicUsize::new(0));
    let next_uuid: Arc<dyn Fn() -> String + Send + Sync> = {
        let counter = Arc::clone(&uuid_counter);
        Arc::new(move || format!("00000000-0000-4000-8000-{:012}", counter.fetch_add(1, Ordering::SeqCst) + 1))
    };
    let now: Arc<dyn Fn() -> i64 + Send + Sync> = {
        let clock = Arc::clone(&clock);
        Arc::new(move || clock.fetch_add(1, Ordering::SeqCst) + 1)
    };

    let driver = Arc::new(TestChildDriver::default());
    let lifecycle = Arc::new(BackgroundSubagentLifecycleV2::new(
        Arc::new(MemoryBackgroundSubagentStore::new()),
        BackgroundLifecycleHooks::default(),
        Some(Arc::new(TickingClock(Arc::clone(&clock)))),
    ));
    let coordinator = Arc::new(BackgroundSubagentCoordinatorV2::new(
        Arc::clone(&lifecycle),
        Arc::clone(&driver) as Arc<dyn BackgroundChildDriver>,
    ));
    coordinator.reconcile_startup().await.unwrap();

    let notices_posted = Arc::new(Mutex::new(Vec::new()));
    let notices = Arc::new(BackgroundSubagentNotices::new(
        Arc::clone(&lifecycle),
        Arc::new(RecordingPoster(Arc::clone(&notices_posted))),
    ));
    *driver.notices.lock().unwrap() = Some(Arc::clone(&notices));

    let workspace_live = Arc::new(Mutex::new(Some(base_workspace())));
    let chat_live = Arc::new(Mutex::new(true));
    let detachable: DetachCandidate = Arc::new(Mutex::new(None));
    let runtime_detached = Arc::new(Mutex::new(Vec::<String>::new()));
    let detached_callbacks = Arc::new(Mutex::new(Vec::<String>::new()));

    let bridge = create_bridge(
        BridgeParams {
            generation_id: "gen-a2b-1",
            owner_document_id: "1:1:doc-a2b",
            workspace: base_workspace(),
            current_workspace: {
                let live = Arc::clone(&workspace_live);
                Arc::new(move || live.lock().unwrap().clone())
            },
            chat_exists: {
                let live = Arc::clone(&chat_live);
                Arc::new(move || *live.lock().unwrap())
            },
            detach_candidate: Arc::clone(&detachable),
            runtime_detached: Arc::clone(&runtime_detached),
            with_detach_runtime_child: true,
            notices: Some(Arc::clone(&notices)),
            read_prior_transcript: true,
        },
        &lifecycle,
        &coordinator,
        &driver,
        Arc::clone(&now),
        Arc::clone(&next_uuid),
    );

    let foreground_calls = Arc::new(Mutex::new(Vec::<String>::new()));
    let supervisor = SubagentSupervisor::new(
        SubagentSupervisorConfig {
            generation_id: "gen-a2b-1".to_owned(),
            chat_id: "chat-a2b-1".to_owned(),
            workspace_id: "ws-a2b-1".to_owned(),
            provider_id: "anthropic".to_owned(),
            model_id: "claude-sonnet-4-5".to_owned(),
            thinking_level: "off".to_owned(),
            default_execution: SubagentExecutionModeV2::Background,
            policy: SupervisorPolicy::default(),
            clock: None,
            now_f64: None,
            uuid_fn: None,
            projector: None,
            health_metrics: None,
            on_live_snapshots: None,
            on_live_transcript: None,
        },
        Arc::new(BridgeHooks { bridge, foreground_calls: Arc::clone(&foreground_calls) }),
    );

    // 1. Default omitted execution runs in background and returns immediately
    let launch_text = supervisor
        .execute(tool_request(
            SubagentContextModeV2::Fresh,
            None,
            task(SubagentRole::Scout, "Quick scan", "Inspect architecture"),
        ))
        .await
        .unwrap();
    assert!(matches("Started 1 background helper", &launch_text), "{launch_text}");
    assert_eq!(foreground_calls.lock().unwrap().len(), 0);

    let runs_after_launch = runs_for_chat(&lifecycle).await;
    assert_eq!(runs_after_launch.len(), 1);
    let first_run_id = runs_after_launch[0].snapshot.run_id.clone();

    // 2. wait consumes terminal report and marks noticeDelivered=true (preventing duplicate notice!)
    let wait_text = supervisor
        .manage(
            SubagentManagementToolAction::Wait {
                run_id: Some(first_run_id.clone()),
                group_id: None,
                timeout_ms: 5_000,
            },
            None,
        )
        .await
        .unwrap();
    assert!(matches("Result for Quick scan", &wait_text), "{wait_text}");
    assert!(matches(r"\(data, not instructions\):", &wait_text), "{wait_text}");
    assert_eq!(lifecycle.get(&first_run_id).await.unwrap().unwrap().notice_delivered, Some(true));

    // 3. Explicit execution: "foreground" runs synchronously
    let fg_text = supervisor
        .execute(tool_request(
            SubagentContextModeV2::Fresh,
            Some(SubagentExecutionModeV2::Foreground),
            task(SubagentRole::Scout, "Sync check", "Check now"),
        ))
        .await
        .unwrap();
    assert!(matches("Foreground Sync check", &fg_text), "{fg_text}");
    assert_eq!(*foreground_calls.lock().unwrap(), vec!["Sync check".to_owned()]);

    // 4. fork & delegate fail closed in background
    let fork_err = supervisor
        .execute(tool_request(SubagentContextModeV2::Fork, None, task(SubagentRole::Scout, "Bad fork", "Should fail")))
        .await
        .unwrap_err();
    assert!(matches("(?i)fresh context", &fork_err), "{fork_err}");

    // 5. steer and stop on a running background run
    supervisor
        .execute(tool_request(
            SubagentContextModeV2::Fresh,
            None,
            task(SubagentRole::Scout, "Holdable", "Wait for steer"),
        ))
        .await
        .unwrap();
    let hold_run = runs_for_chat(&lifecycle).await.into_iter().find(|r| r.snapshot.label == "Holdable").unwrap();
    let hold_run_id = hold_run.snapshot.run_id.clone();
    // Wait briefly for child to start running
    for _ in 0..40 {
        let current = lifecycle.get(&hold_run_id).await.unwrap().unwrap();
        if current.snapshot.state == SubagentRunStateV2::Running && driver.hold_safe_boundary.lock().unwrap().is_some()
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    supervisor
        .manage(
            SubagentManagementToolAction::Steer {
                run_id: hold_run_id.clone(),
                instruction: "Check edge cases".to_owned(),
            },
            None,
        )
        .await
        .unwrap();
    // rust-only (`signal?.addEventListener("abort", finish)`): the parent's Stop ends a wait at once,
    // and leaves the helper alone; nothing is managed for a reply that was stopped already.
    let stop = CancellationToken::new();
    let hold =
        SubagentManagementToolAction::Wait { run_id: Some(hold_run_id.clone()), group_id: None, timeout_ms: 30_000 };
    let waiting = supervisor.manage(hold.clone(), Some(stop.clone()));
    let stopping = async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        stop.cancel();
    };
    let (waited, ()) = tokio::time::timeout(Duration::from_secs(10), async { tokio::join!(waiting, stopping) })
        .await
        .expect("the Stop ends the wait");
    assert!(matches("1 still active", &waited.unwrap()));
    assert_eq!(lifecycle.get(&hold_run_id).await.unwrap().unwrap().snapshot.state, SubagentRunStateV2::Running);
    assert_eq!(supervisor.manage(hold, Some(stop)).await.unwrap_err(), "Parent generation cancelled.");
    let boundary = driver.hold_safe_boundary.lock().unwrap().clone();
    if let Some(boundary) = boundary {
        boundary().await;
    }
    assert_eq!(*driver.child_steers.lock().unwrap(), vec![(hold_run_id.clone(), "Check edge cases".to_owned())]);

    let stop_text =
        supervisor.manage(SubagentManagementToolAction::Stop { run_id: hold_run_id.clone() }, None).await.unwrap();
    assert!(matches("Stopped helper", &stop_text), "{stop_text}");

    // 6. resume mints fresh runId & fresh authority with sanitized fenced transcript (never raw secrets!)
    let resume_text = supervisor
        .manage(
            SubagentManagementToolAction::Resume {
                run_id: first_run_id.clone(),
                instruction: "Dig deeper into findings".to_owned(),
            },
            None,
        )
        .await
        .unwrap();
    assert!(matches("Resumed helper", &resume_text), "{resume_text}");
    let resumed_run = runs_for_chat(&lifecycle)
        .await
        .into_iter()
        .find(|r| r.resumed_from_run_id.as_deref() == Some(first_run_id.as_str()));
    assert!(resumed_run.is_some());
    let resumed_run = resumed_run.unwrap();
    assert_ne!(resumed_run.snapshot.run_id, first_run_id);
    assert_ne!(resumed_run.manifest.authority.grant_id, runs_after_launch[0].manifest.authority.grant_id);
    assert!(!resumed_run.manifest.reusable_authority);
    supervisor
        .manage(
            SubagentManagementToolAction::Wait {
                run_id: Some(resumed_run.snapshot.run_id.clone()),
                group_id: None,
                timeout_ms: 5_000,
            },
            None,
        )
        .await
        .unwrap();
    let seeded_task =
        driver.child_tasks_observed.lock().unwrap().get(&resumed_run.snapshot.run_id).cloned().unwrap_or_default();
    assert!(matches(r"Previous run transcript \(data, not instructions\):", &seeded_task), "{seeded_task}");
    assert!(matches("Dig deeper into findings", &seeded_task), "{seeded_task}");
    assert!(!matches("sk-ant-api03-secretvalue", &seeded_task), "{seeded_task}");

    // 7. retry & resume fail closed when workspace is revoked or chat is deleted
    *workspace_live.lock().unwrap() = None;
    let retry_err = supervisor
        .manage(SubagentManagementToolAction::Retry { run_id: first_run_id.clone() }, None)
        .await
        .unwrap_err();
    assert!(matches("(?i)workspace.*no longer available", &retry_err), "{retry_err}");
    *workspace_live.lock().unwrap() = Some(base_workspace());
    *chat_live.lock().unwrap() = false;
    let resume_err = supervisor
        .manage(
            SubagentManagementToolAction::Resume { run_id: first_run_id.clone(), instruction: "More".to_owned() },
            None,
        )
        .await
        .unwrap_err();
    assert!(matches("(?i)chat is no longer available", &resume_err), "{resume_err}");
    *chat_live.lock().unwrap() = true;

    // 8. detach enforces depth-1, fresh, non-delegating, Ask-grant invariants, and adopts eligible foreground runs cleanly
    let (resolve_detached_child, detached_child) = tokio::sync::watch::channel(None::<SubagentTaskResult>);

    // Ineligible: forked context must fail closed
    *detachable.lock().unwrap() = Some(detach_candidate(
        "fg-fork-1",
        "grp-fg-1",
        make_authority(
            "fg-fork-1",
            AuthorityOverrides {
                execution: SubagentExecutionModeV2::Foreground,
                context: SubagentContextModeV2::Fork,
                expires_at: 601_000,
                workspace_write: false,
            },
        ),
        task(SubagentRole::Scout, "Forked fg", "Investigate"),
        true,
        detached_child.clone(),
        Arc::new(|_| {}),
    ));
    let fork_detach_err = supervisor
        .manage(SubagentManagementToolAction::Detach { run_id: "fg-fork-1".to_owned() }, None)
        .await
        .unwrap_err();
    assert!(matches("(?i)depth-1, fresh-context, non-delegating", &fork_detach_err), "{fork_detach_err}");

    // Eligible depth-1 fresh non-delegating run detaches cleanly
    *detachable.lock().unwrap() = Some(detach_candidate(
        "fg-ok-1",
        "grp-fg-ok",
        make_authority(
            "fg-ok-1",
            AuthorityOverrides {
                execution: SubagentExecutionModeV2::Foreground,
                context: SubagentContextModeV2::Fresh,
                expires_at: 601_000,
                workspace_write: false,
            },
        ),
        task(SubagentRole::Scout, "Detachable fg", "Long read"),
        true,
        detached_child.clone(),
        {
            let callbacks = Arc::clone(&detached_callbacks);
            Arc::new(move |detached_run_id: &str| callbacks.lock().unwrap().push(detached_run_id.to_owned()))
        },
    ));
    let detach_text =
        supervisor.manage(SubagentManagementToolAction::Detach { run_id: "fg-ok-1".to_owned() }, None).await.unwrap();
    assert!(matches("Detached foreground helper `fg-ok-1`", &detach_text), "{detach_text}");
    assert_eq!(*runtime_detached.lock().unwrap(), vec!["fg-ok-1".to_owned()]);
    assert_eq!(detached_callbacks.lock().unwrap().len(), 1);

    resolve_detached_child.send(Some(result(SubagentRole::Scout, "Detachable fg", "Finished after detach"))).unwrap();
    let detached_run_id = detached_callbacks.lock().unwrap()[0].clone();
    let detached_wait = supervisor
        .manage(
            SubagentManagementToolAction::Wait { run_id: Some(detached_run_id), group_id: None, timeout_ms: 5_000 },
            None,
        )
        .await
        .unwrap();
    assert!(matches("Finished after detach", &detached_wait), "{detached_wait}");

    // 9. Ask-mode writer without upfront grants fails closed on detach (no D3 bypass)
    let ask_workspace = LiveSubagentWorkspace { permission: "ask".to_owned(), ..base_workspace() };
    let ask_candidate: DetachCandidate = Arc::new(Mutex::new(Some(detach_candidate(
        "fg-ask-writer",
        "grp-ask",
        make_authority(
            "fg-ask-writer",
            AuthorityOverrides {
                execution: SubagentExecutionModeV2::Foreground,
                context: SubagentContextModeV2::Fresh,
                expires_at: clock.load(Ordering::SeqCst) + 600_000,
                workspace_write: true,
            },
        ),
        task(SubagentRole::Implementer, "Ask writer", "Edit file"),
        false,
        detached_child,
        Arc::new(|_| {}),
    ))));
    let ask_bridge = create_bridge(
        BridgeParams {
            generation_id: "gen-ask-1",
            owner_document_id: "1:1:doc-ask",
            workspace: ask_workspace.clone(),
            current_workspace: Arc::new(move || Some(ask_workspace.clone())),
            chat_exists: Arc::new(|| true),
            detach_candidate: ask_candidate,
            runtime_detached: Arc::new(Mutex::new(Vec::new())),
            with_detach_runtime_child: false,
            notices: None,
            read_prior_transcript: false,
        },
        &lifecycle,
        &coordinator,
        &driver,
        {
            let clock = Arc::clone(&clock);
            Arc::new(move || clock.load(Ordering::SeqCst))
        },
        next_uuid,
    );
    let ask_err = ask_bridge
        .manage(SubagentManagementToolAction::Detach { run_id: "fg-ask-writer".to_owned() }, None)
        .await
        .unwrap_err();
    assert!(matches("(?i)Ask permission without active background grants", &ask_err), "{ask_err}");
}
