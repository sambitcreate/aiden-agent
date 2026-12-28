//! port-of: main/services/subagents/workflow-reuse-core.test.ts
//!
//! What a restart does to a saved workflow (`reconcileWorkflowRunAfterRestart`) is no function of
//! its own here: the cases of it open the store on a profile again, as the app does.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use aiden_subagent_tools::workflow::resume_service::{
    ClaimWorkflowResumeResult, InMemoryWorkflowResumeStore, RunStoreV2WorkflowResumeAdapter, WorkflowResumeStorePort,
};
use aiden_subagent_tools::workflow::reuse_core::{
    ERR_AUTHORITY_DENIED_ON_RESUME, ERR_CROSS_SCOPE_REUSE_FORBIDDEN, ERR_WORKTREE_DRIFT_DETECTED,
    EvaluateStepReuseInput, MAX_WORKFLOW_REPLAY_BYTES, MAX_WORKFLOW_RESUME_CHAIN_DEPTH, StepReuseEvaluationResult,
    WORKFLOW_AUTO_RESUME_MAX_AGE_MS, WORKFLOW_RECORD_VERSION_V2, WorkflowActiveClaimV2, WorkflowDescriptorKind,
    WorkflowLaunchDescriptorV2, WorkflowRunRecordV2, WorkflowRunStateV2, WorkflowStepAcceptanceOutcomeV2,
    WorkflowStepCapabilitiesV2, WorkflowStepJournalEntryV2, WorkflowStepOutcomeV2, WorktreeReuseStatus,
    canonicalize_json_for_fingerprint, compute_workflow_definition_digest, compute_workflow_step_fingerprint,
    evaluate_workflow_step_reuse_eligibility, is_workflow_eligible_for_auto_resume, is_workflow_explicitly_resumable,
    parse_workflow_run_record_v2, sanitize_workflow_descriptor_payload_json, sanitize_workflow_replay_structured_json,
    sanitize_workflow_replay_summary, workflow_has_uncompleted_mutating_steps,
};
use aiden_subagents::run_store_v2::{
    ProductionSubagentRunStoreOptions, SubagentRunStoreV2, create_production_subagent_run_store,
};
use aiden_subagents::wire::{SubagentWorkflowIsolation, parse_subagent_run_snapshot_v2};
use serde_json::json;

fn make_step() -> WorkflowStepJournalEntryV2 {
    let digest = compute_workflow_definition_digest(WorkflowDescriptorKind::Pipeline, &json!({ "lanes": [] }), None);
    let fp = compute_workflow_step_fingerprint(
        &digest,
        Some("lane-api"),
        "implement",
        &json!({ "role": "implementer", "task": "Build API" }),
        Some("0123456789abcdef0123456789abcdef01234567"),
    );
    WorkflowStepJournalEntryV2 {
        step_key: "implement".to_owned(),
        lane_id: "lane-api".to_owned(),
        stage_index: 0,
        role: "implementer".to_owned(),
        fingerprint: fp,
        outcome: WorkflowStepOutcomeV2::Completed,
        acceptance_outcome: WorkflowStepAcceptanceOutcomeV2::Passed,
        acceptance_required: true,
        required_capabilities: WorkflowStepCapabilitiesV2 {
            workspace_read: true,
            workspace_write: true,
            shell: false,
            web: false,
            delegation: false,
        },
        base_git_head_sha: Some("0123456789abcdef0123456789abcdef01234567".to_owned()),
        worktree_head_sha: Some("abcdef0123456789abcdef0123456789abcdef01".to_owned()),
        run_id: Some("run_wf_step_1".to_owned()),
        replay_summary: Some("Implemented API route and unit tests.".to_owned()),
        replay_structured_output_json: Some(json!({ "ok": true, "files": ["api.ts"] }).to_string()),
        recorded_at: 1_700_000_000_000,
    }
}

fn make_workflow_record() -> WorkflowRunRecordV2 {
    let digest = compute_workflow_definition_digest(WorkflowDescriptorKind::Pipeline, &json!({ "lanes": [] }), None);
    WorkflowRunRecordV2 {
        version: WORKFLOW_RECORD_VERSION_V2,
        workflow_id: "wf_reuse_core_1".to_owned(),
        chat_id: "chat_wf_1".to_owned(),
        workspace_id: "ws_wf_1".to_owned(),
        state: WorkflowRunStateV2::Interrupted,
        created_at: 1_700_000_000_000,
        updated_at: 1_700_000_010_000,
        finished_at: Some(1_700_000_010_000),
        resumed_from_workflow_id: None,
        resume_chain_depth: 0,
        auto_resume_eligible: true,
        descriptor: WorkflowLaunchDescriptorV2 {
            version: WORKFLOW_RECORD_VERSION_V2,
            kind: WorkflowDescriptorKind::Pipeline,
            definition_digest: digest,
            resource_name: None,
            label: Some("Release pipeline".to_owned()),
            isolation: SubagentWorkflowIsolation::LaneWorktree,
            sanitized_payload_json: json!({ "lanes": [] }).to_string(),
            reusable_authority: false,
        },
        steps: vec![make_step()],
        active_claim: None,
    }
}

/// Aiden is opened on the profile in `dir` at `now`: its helper store, and the resume service's view.
async fn opened(dir: &Path, now: i64) -> (Arc<SubagentRunStoreV2>, RunStoreV2WorkflowResumeAdapter) {
    let dispatcher = create_production_subagent_run_store(ProductionSubagentRunStoreOptions {
        user_data_directory: std::fs::canonicalize(dir).unwrap(),
        environment: HashMap::new(),
        storage_factory: None,
        now: Some(Arc::new(move || now)),
        delete_chat_transcripts: None,
        delete_chat_fork_overflows: None,
    })
    .unwrap();
    dispatcher.initialize().await.unwrap();
    let store = Arc::clone(dispatcher.v2_store().expect("the V2 store is on by default"));
    (Arc::clone(&store), RunStoreV2WorkflowResumeAdapter::new(store))
}

/// `record` was saved at `saved_at` by an Aiden that then crashed; this is what a start at
/// `restarted_at` makes of it.
async fn after_restart(record: &WorkflowRunRecordV2, saved_at: i64, restarted_at: i64) -> WorkflowRunRecordV2 {
    let dir = tempfile::tempdir().unwrap();
    let (store, workflows) = opened(dir.path(), saved_at).await;
    workflows.upsert_workflow_run(record.clone()).await.unwrap();
    store.close().await.unwrap();
    let (_, workflows) = opened(dir.path(), restarted_at).await;
    workflows.get_workflow_run(&record.workflow_id).await.expect("the workflow is still saved")
}

/// ts: workflow-reuse-core parses valid WorkflowRunRecordV2 and rejects reusableAuthority!==false, unknown keys, and over-limit depth
#[test]
fn parses_valid_record_and_rejects_reusable_authority_unknown_keys_and_over_limit_depth() {
    let valid = make_workflow_record();
    let valid_json = serde_json::to_value(&valid).unwrap();
    let parsed = parse_workflow_run_record_v2(&valid_json).expect("valid");
    assert!(!parsed.descriptor.reusable_authority);
    assert_eq!(parsed.steps.len(), 1);

    let mut bad_auth = valid_json.clone();
    bad_auth["descriptor"]["reusableAuthority"] = json!(true);
    assert!(parse_workflow_run_record_v2(&bad_auth).is_none());

    let mut extra = valid_json.clone();
    extra["extraKey"] = json!("smuggled");
    assert!(parse_workflow_run_record_v2(&extra).is_none());

    let mut deep = valid_json.clone();
    deep["resumeChainDepth"] = json!(MAX_WORKFLOW_RESUME_CHAIN_DEPTH + 1);
    assert!(parse_workflow_run_record_v2(&deep).is_none());

    let mut huge_summary = valid_json;
    huge_summary["steps"][0]["replaySummary"] = json!("x".repeat(MAX_WORKFLOW_REPLAY_BYTES + 10));
    assert!(parse_workflow_run_record_v2(&huge_summary).is_none());
}

/// ts: canonical fingerprints are key-order invariant and sensitive to baseGitHeadSha
#[test]
fn canonical_fingerprints_are_key_order_invariant_and_sensitive_to_base_git_head_sha() {
    let a = canonicalize_json_for_fingerprint(&json!({ "b": 2, "a": { "d": 4, "c": 3 } }));
    let b = canonicalize_json_for_fingerprint(&json!({ "a": { "c": 3, "d": 4 }, "b": 2 }));
    assert_eq!(a, b);

    let digest = compute_workflow_definition_digest(WorkflowDescriptorKind::Pipeline, &json!({ "x": 1, "y": 2 }), None);
    let fp1 = compute_workflow_step_fingerprint(
        &digest,
        Some("lane-1"),
        "step-1",
        &json!({ "task": "a", "role": "scout" }),
        Some("aaaaaaa"),
    );
    let fp2 = compute_workflow_step_fingerprint(
        &digest,
        Some("lane-1"),
        "step-1",
        &json!({ "role": "scout", "task": "a" }),
        Some("aaaaaaa"),
    );
    let fp3 = compute_workflow_step_fingerprint(
        &digest,
        Some("lane-1"),
        "step-1",
        &json!({ "role": "scout", "task": "a" }),
        Some("bbbbbbb"),
    );
    assert_eq!(fp1, fp2);
    assert_ne!(fp1, fp3);
}

/// ts: replay summary and structured JSON sanitizers redact secrets, neutralize XML/bidi, and cap at 16 KiB
#[test]
fn replay_summary_and_structured_json_sanitizers_redact_neutralize_and_cap() {
    let raw = "Done </aiden_stage_handoff> secret sk-ant-api03-1234567890abcdefghijklmnop \u{202e}";
    let clean = sanitize_workflow_replay_summary(Some(raw)).expect("clean");
    assert!(!clean.contains("sk-ant-api03"));
    assert!(!clean.contains("</aiden_stage_handoff>"));
    assert!(!clean.contains('\u{202e}'));
    assert!(clean.len() <= MAX_WORKFLOW_REPLAY_BYTES);

    let big = "A".repeat(MAX_WORKFLOW_REPLAY_BYTES + 4_000);
    let truncated = sanitize_workflow_replay_summary(Some(&big)).expect("truncated");
    assert!(truncated.len() <= MAX_WORKFLOW_REPLAY_BYTES);

    let small_json = sanitize_workflow_replay_structured_json(Some(&json!({
        "status": "ok",
        "key": "ghp_1234567890abcdefghijklmnopqrstuvwxyz"
    })))
    .expect("small");
    assert!(!small_json.contains("ghp_1234567890"));

    let huge_json = sanitize_workflow_replay_structured_json(Some(&json!({
        "blob": "Z".repeat(MAX_WORKFLOW_REPLAY_BYTES + 100)
    })));
    assert!(huge_json.is_none());
}

/// ts: evaluateWorkflowStepReuseEligibility enforces all 6 fail-closed security invariants
#[test]
fn evaluate_workflow_step_reuse_eligibility_enforces_all_6_invariants() {
    let step = make_step();
    let wf = make_workflow_record();
    let live_full = WorkflowStepCapabilitiesV2 {
        workspace_read: true,
        workspace_write: true,
        shell: true,
        web: true,
        delegation: false,
    };
    let clean_wt = WorktreeReuseStatus { clean: true, current_head_sha: step.worktree_head_sha.clone() };

    let ok = evaluate_workflow_step_reuse_eligibility(&EvaluateStepReuseInput {
        source_workflow: &wf,
        target_chat_id: &wf.chat_id,
        target_workspace_id: &wf.workspace_id,
        lane_id: &step.lane_id,
        step_key: &step.step_key,
        expected_fingerprint: &step.fingerprint,
        live_capabilities: live_full,
        worktree_status: Some(&clean_wt),
    });
    assert!(matches!(ok, StepReuseEvaluationResult::Reusable { .. }));

    // 1. Cross-chat forbidden.
    let cross = evaluate_workflow_step_reuse_eligibility(&EvaluateStepReuseInput {
        source_workflow: &wf,
        target_chat_id: "chat_other",
        target_workspace_id: &wf.workspace_id,
        lane_id: &step.lane_id,
        step_key: &step.step_key,
        expected_fingerprint: &step.fingerprint,
        live_capabilities: live_full,
        worktree_status: Some(&clean_wt),
    });
    assert!(matches!(
        cross,
        StepReuseEvaluationResult::NotReusable { error_code: Some(ERR_CROSS_SCOPE_REUSE_FORBIDDEN), .. }
    ));

    // 2. Outcome not completed.
    let mut failed_wf = wf.clone();
    failed_wf.steps[0].outcome = WorkflowStepOutcomeV2::Failed;
    let failed_res = evaluate_workflow_step_reuse_eligibility(&EvaluateStepReuseInput {
        source_workflow: &failed_wf,
        target_chat_id: &failed_wf.chat_id,
        target_workspace_id: &failed_wf.workspace_id,
        lane_id: &step.lane_id,
        step_key: &step.step_key,
        expected_fingerprint: &step.fingerprint,
        live_capabilities: live_full,
        worktree_status: Some(&clean_wt),
    });
    assert!(matches!(failed_res, StepReuseEvaluationResult::NotReusable { reason: "not_completed", .. }));

    // 3. Track B acceptance rejected.
    let mut rej_wf = wf.clone();
    rej_wf.steps[0].acceptance_outcome = WorkflowStepAcceptanceOutcomeV2::Rejected;
    let rej_res = evaluate_workflow_step_reuse_eligibility(&EvaluateStepReuseInput {
        source_workflow: &rej_wf,
        target_chat_id: &rej_wf.chat_id,
        target_workspace_id: &rej_wf.workspace_id,
        lane_id: &step.lane_id,
        step_key: &step.step_key,
        expected_fingerprint: &step.fingerprint,
        live_capabilities: live_full,
        worktree_status: Some(&clean_wt),
    });
    assert!(matches!(rej_res, StepReuseEvaluationResult::NotReusable { reason: "acceptance_not_passed", .. }));

    // 4. Fingerprint mismatch.
    let fp_res = evaluate_workflow_step_reuse_eligibility(&EvaluateStepReuseInput {
        source_workflow: &wf,
        target_chat_id: &wf.chat_id,
        target_workspace_id: &wf.workspace_id,
        lane_id: &step.lane_id,
        step_key: &step.step_key,
        expected_fingerprint: &"0".repeat(64),
        live_capabilities: live_full,
        worktree_status: Some(&clean_wt),
    });
    assert!(matches!(fp_res, StepReuseEvaluationResult::NotReusable { reason: "fingerprint_mismatch", .. }));

    // 5. Capability revoked.
    let mut no_write = live_full;
    no_write.workspace_write = false;
    let cap_res = evaluate_workflow_step_reuse_eligibility(&EvaluateStepReuseInput {
        source_workflow: &wf,
        target_chat_id: &wf.chat_id,
        target_workspace_id: &wf.workspace_id,
        lane_id: &step.lane_id,
        step_key: &step.step_key,
        expected_fingerprint: &step.fingerprint,
        live_capabilities: no_write,
        worktree_status: Some(&clean_wt),
    });
    assert!(matches!(
        cap_res,
        StepReuseEvaluationResult::NotReusable { error_code: Some(ERR_AUTHORITY_DENIED_ON_RESUME), .. }
    ));

    // 6. Worktree dirty or HEAD moved.
    let dirty_wt = WorktreeReuseStatus { clean: false, current_head_sha: step.worktree_head_sha.clone() };
    let dirty_res = evaluate_workflow_step_reuse_eligibility(&EvaluateStepReuseInput {
        source_workflow: &wf,
        target_chat_id: &wf.chat_id,
        target_workspace_id: &wf.workspace_id,
        lane_id: &step.lane_id,
        step_key: &step.step_key,
        expected_fingerprint: &step.fingerprint,
        live_capabilities: live_full,
        worktree_status: Some(&dirty_wt),
    });
    assert!(matches!(
        dirty_res,
        StepReuseEvaluationResult::NotReusable { error_code: Some(ERR_WORKTREE_DRIFT_DETECTED), .. }
    ));

    let moved_wt = WorktreeReuseStatus { clean: true, current_head_sha: Some("9".repeat(40)) };
    let moved_res = evaluate_workflow_step_reuse_eligibility(&EvaluateStepReuseInput {
        source_workflow: &wf,
        target_chat_id: &wf.chat_id,
        target_workspace_id: &wf.workspace_id,
        lane_id: &step.lane_id,
        step_key: &step.step_key,
        expected_fingerprint: &step.fingerprint,
        live_capabilities: live_full,
        worktree_status: Some(&moved_wt),
    });
    assert!(matches!(
        moved_res,
        StepReuseEvaluationResult::NotReusable { error_code: Some(ERR_WORKTREE_DRIFT_DETECTED), .. }
    ));
}

/// ts: restart reconciliation, 24h auto-resume cutoff, and explicit resumability enforce lifecycle rules
#[tokio::test]
async fn restart_reconciliation_24h_auto_resume_cutoff_and_explicit_resumability() {
    let now = 1_700_000_050_000;
    let mut running = make_workflow_record();
    running.state = WorkflowRunStateV2::Running;
    running.finished_at = None;
    running.active_claim = Some(WorkflowActiveClaimV2 {
        claim_id: "wfclaim_stale".to_owned(),
        owner_id: "dead_pid".to_owned(),
        claimed_at: now - 10_000,
        expires_at: now + 60_000,
    });
    let reconciled = after_restart(&running, now - 10_000, now).await;
    assert_eq!(reconciled.state, WorkflowRunStateV2::Interrupted);
    assert!(reconciled.active_claim.is_none());
    assert!(is_workflow_eligible_for_auto_resume(&reconciled, now + 1_000));
    assert!(!is_workflow_eligible_for_auto_resume(&reconciled, now + WORKFLOW_AUTO_RESUME_MAX_AGE_MS + 1));

    let mut stopped = make_workflow_record();
    stopped.state = WorkflowRunStateV2::Stopped;
    assert!(!is_workflow_eligible_for_auto_resume(&stopped, stopped.updated_at + 1_000));
    assert!(is_workflow_explicitly_resumable(&stopped));

    let mut maxed = make_workflow_record();
    maxed.resume_chain_depth = MAX_WORKFLOW_RESUME_CHAIN_DEPTH;
    assert!(!is_workflow_eligible_for_auto_resume(&maxed, maxed.updated_at + 1_000));
    assert!(!is_workflow_explicitly_resumable(&maxed));
}

/// ts: SubagentRunStoreV2 loads legacy V2 store lacking workflows, reconciles running workflows on restart, enforces atomic CAS claims, and purges workflows on deleteChat
#[tokio::test]
async fn store_reconciles_running_enforces_atomic_cas_claims_and_purges_on_delete_chat() {
    // A V2 file from before workflows were saved: no `workflows` key.
    let legacy = json!({
        "version": 2,
        "storeRevision": 2,
        "migration": {
            "status": "committed",
            "adapterVersion": 1,
            "source": "missing",
            "sourceGeneration": "missing",
            "sourceSha256": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            "migratedAt": 1,
        },
        "snapshots": [],
        "manifests": [],
        "backgroundRuns": [],
        "acceptanceRecords": [],
        "approvals": [],
        "effects": [],
        "pendingChatDeletions": [],
        "deletionTransactions": [],
    });
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("subagent-runs-v2/runs.json");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, legacy.to_string()).unwrap();
    let clock = 1_700_000_010_000;
    let (store, workflows) = opened(dir.path(), clock).await;
    assert!(workflows.list_interrupted_workflow_runs(50).await.is_empty());

    let mut running = make_workflow_record();
    running.state = WorkflowRunStateV2::Running;
    running.finished_at = None;
    running.active_claim = Some(WorkflowActiveClaimV2 {
        claim_id: "wfclaim_crash".to_owned(),
        owner_id: "old_process".to_owned(),
        claimed_at: clock,
        expires_at: clock + 60_000,
    });
    workflows.upsert_workflow_run(running.clone()).await.unwrap();
    store.close().await.unwrap();

    // Opened again: running is interrupted now, and the closed app's claim is gone.
    let clock = clock + 5_000;
    let (store, workflows) = opened(dir.path(), clock).await;
    let interrupted = workflows.list_interrupted_workflow_runs(50).await;
    assert_eq!(interrupted.len(), 1);
    assert_eq!(interrupted[0].state, WorkflowRunStateV2::Interrupted);
    assert!(interrupted[0].active_claim.is_none());

    let (id, chat) = (&running.workflow_id, &running.chat_id);
    let c1 = workflows.claim_workflow_resume(id, chat, "wfclaim_a", "owner_a", 60_000, clock).await;
    assert!(matches!(c1, ClaimWorkflowResumeResult::Claimed(_)));
    let c2 = workflows.claim_workflow_resume(id, chat, "wfclaim_b", "owner_b", 60_000, clock).await;
    assert_eq!(c2, ClaimWorkflowResumeResult::Rejected("busy"));
    assert!(!workflows.release_workflow_resume_claim(id, "wfclaim_wrong").await);
    assert!(workflows.release_workflow_resume_claim(id, "wfclaim_a").await);

    store.delete_chat(chat).await.unwrap();
    assert!(workflows.get_workflow_run(id).await.is_none());
    assert!(workflows.list_workflow_runs_by_chat(chat).await.is_empty());
    assert!(workflows.list_interrupted_workflow_runs(50).await.is_empty());
}

/// ts: reconcileWorkflowRunAfterRestart preserves updatedAt so >24h crashed workflows are NOT auto-resumed (#268-1)
#[tokio::test]
async fn reconcile_preserves_updated_at_so_stale_crashed_workflows_not_auto_resumed() {
    let now = 1_700_200_000_000;
    let mut stale = make_workflow_record();
    stale.state = WorkflowRunStateV2::Running;
    stale.created_at = now - WORKFLOW_AUTO_RESUME_MAX_AGE_MS - 3_600_000;
    stale.updated_at = now - WORKFLOW_AUTO_RESUME_MAX_AGE_MS - 3_600_000;
    stale.finished_at = None;
    stale.auto_resume_eligible = true;
    stale.active_claim = Some(WorkflowActiveClaimV2 {
        claim_id: "wfclaim_old".to_owned(),
        owner_id: "dead_pid".to_owned(),
        claimed_at: stale.updated_at,
        expires_at: now - 1_000,
    });

    let reconciled = after_restart(&stale, stale.updated_at, now).await;
    assert_eq!(reconciled.state, WorkflowRunStateV2::Interrupted);
    assert!(reconciled.active_claim.is_none());
    assert_eq!(reconciled.updated_at, stale.updated_at);
    assert!(!is_workflow_eligible_for_auto_resume(&reconciled, now));
}

/// ts: workflowHasUncompletedMutatingSteps detects unstarted downstream mutating stages in descriptor (#268-2) and sanitizeWorkflowDescriptorPayloadJson strips reuseFrom and redacts secrets (#267-1, #268-4)
#[test]
fn workflow_has_uncompleted_mutating_steps_and_sanitize_descriptor_payload() {
    let two_stage = json!({
        "label": "Scout then Implement",
        "reuseFrom": "wf_prior",
        "lanes": [{
            "laneId": "lane-a",
            "stages": [
                { "key": "s0", "role": "scout", "task": "Inspect with sk-ant-api03-1234567890abcdefghijklmnop" },
                { "key": "s1", "role": "implementer", "task": "Edit files", "capabilities": { "workspaceWrite": true } }
            ]
        }]
    });
    let sanitized = sanitize_workflow_descriptor_payload_json(&two_stage);
    assert!(!sanitized.contains("reuseFrom"));
    assert!(!sanitized.contains("sk-ant-api03-1234567890"));

    let d1 = compute_workflow_definition_digest(WorkflowDescriptorKind::Pipeline, &two_stage, None);
    let mut without_reuse = two_stage;
    without_reuse.as_object_mut().unwrap().remove("reuseFrom");
    let d2 = compute_workflow_definition_digest(WorkflowDescriptorKind::Pipeline, &without_reuse, None);
    assert_eq!(d1, d2);

    let mut crashed = make_workflow_record();
    crashed.descriptor.definition_digest = d1;
    crashed.descriptor.sanitized_payload_json = sanitized;
    crashed.steps = vec![WorkflowStepJournalEntryV2 {
        lane_id: "lane-a".to_owned(),
        step_key: "s0".to_owned(),
        stage_index: 0,
        role: "scout".to_owned(),
        outcome: WorkflowStepOutcomeV2::Completed,
        acceptance_required: false,
        acceptance_outcome: WorkflowStepAcceptanceOutcomeV2::NotRequired,
        required_capabilities: WorkflowStepCapabilitiesV2 {
            workspace_read: true,
            workspace_write: false,
            shell: false,
            web: false,
            delegation: false,
        },
        ..make_step()
    }];
    assert!(workflow_has_uncompleted_mutating_steps(&crashed, None));

    // Read-only 2-stage pipeline returns false.
    let ro_payload = json!({
        "lanes": [{ "laneId": "lane-ro", "stages": [{ "key": "s0", "role": "scout", "task": "Read" }, { "key": "s1", "role": "planner", "task": "Plan" }] }]
    });
    let mut ro_wf = make_workflow_record();
    ro_wf.descriptor.sanitized_payload_json = sanitize_workflow_descriptor_payload_json(&ro_payload);
    ro_wf.steps.clear();
    assert!(!workflow_has_uncompleted_mutating_steps(&ro_wf, None));

    // Root web / mcp inherited by unstarted scout returns true (#274-2).
    let web_payload = json!({ "capabilities": { "web": true }, "lanes": [{ "laneId": "lane-web", "stages": [{ "key": "s0", "role": "scout", "task": "Browse" }] }] });
    let mut web_wf = make_workflow_record();
    web_wf.descriptor.sanitized_payload_json = sanitize_workflow_descriptor_payload_json(&web_payload);
    web_wf.steps.clear();
    assert!(workflow_has_uncompleted_mutating_steps(&web_wf, None));

    let mcp_payload = json!({ "capabilities": { "mcp": ["github.search"] }, "lanes": [{ "laneId": "lane-mcp", "stages": [{ "key": "s0", "role": "scout", "task": "Query", "capabilities": { "workspaceRead": true } }] }] });
    let mut mcp_wf = make_workflow_record();
    mcp_wf.descriptor.sanitized_payload_json = sanitize_workflow_descriptor_payload_json(&mcp_payload);
    mcp_wf.steps.clear();
    assert!(workflow_has_uncompleted_mutating_steps(&mcp_wf, None));
}

/// ts: SubagentRunStoreV2 preserves activeClaim against unrelated upserts (#268-5c) and projects canResumeWorkflow on read (#267-3)
#[tokio::test]
async fn store_preserves_active_claim_and_projects_can_resume_workflow() {
    let store = InMemoryWorkflowResumeStore::new();
    let now = 1_700_000_050_000;
    let mut wf = make_workflow_record();
    wf.workflow_id = "wf_res_proj_1".to_owned();
    wf.state = WorkflowRunStateV2::Interrupted;
    store.upsert_workflow_run(wf.clone()).await.unwrap();

    let claimed =
        store.claim_workflow_resume(&wf.workflow_id, &wf.chat_id, "wfclaim_live_1", "owner_1", 60_000, now).await;
    assert!(matches!(claimed, ClaimWorkflowResumeResult::Claimed(_)));

    let mut unrelated = wf.clone();
    unrelated.auto_resume_eligible = false;
    unrelated.active_claim = None;
    store.upsert_workflow_run(unrelated).await.unwrap();
    let after = store.get_workflow_run(&wf.workflow_id).await.unwrap();
    assert_eq!(after.active_claim.as_ref().map(|c| c.claim_id.as_str()), Some("wfclaim_live_1"));

    let mut hijack = wf.clone();
    hijack.active_claim = Some(WorkflowActiveClaimV2 {
        claim_id: "wfclaim_hijack".to_owned(),
        owner_id: "attacker".to_owned(),
        claimed_at: now,
        expires_at: now + 60_000,
    });
    assert!(store.upsert_workflow_run(hijack).await.unwrap_err().contains("cannot overwrite an active resume claim"));
    store.release_workflow_resume_claim(&wf.workflow_id, "wfclaim_live_1").await;

    // Verify canResumeWorkflow projects cleanly on V2 snapshots for resumable workflows.
    let snap = parse_subagent_run_snapshot_v2(&json!({
        "version": 2,
        "runId": "run_proj_1",
        "groupId": "group_proj_1",
        "generationId": "gen_proj_1",
        "childId": "child_proj_1",
        "chatId": wf.chat_id,
        "workspaceId": wf.workspace_id,
        "revision": 1,
        "role": "scout",
        "label": "Stage 0",
        "taskPreview": "Inspect",
        "state": "interrupted",
        "startedAt": now - 1000,
        "updatedAt": now,
        "finishedAt": now,
        "modelId": "claude-sonnet-4-6",
        "turns": 1,
        "tools": 1,
        "tokens": 50,
        "milestones": ["reading"],
        "warnings": [],
        "depth": 1,
        "execution": "foreground",
        "context": "fresh",
        "authorityRevision": 1,
        "canResumeWorkflow": is_workflow_explicitly_resumable(&wf),
        "workflow": {
            "workflowId": wf.workflow_id,
            "laneId": "lane-api",
            "laneIndex": 0,
            "stageKey": "implement",
            "stageIndex": 0,
            "stageCount": 2,
            "laneStatus": "failed"
        }
    }))
    .expect("v2 snap");
    assert_eq!(snap.can_resume_workflow, Some(true));
}
