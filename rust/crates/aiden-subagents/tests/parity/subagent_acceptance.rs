//! port-of: main/services/subagents/subagent-acceptance.test.ts

use std::sync::{Arc, Mutex};

use aiden_approvals::gate::GateAccess;
use aiden_subagents::acceptance::{
    AcceptanceHostShell, AcceptanceReviewerDecision, AcceptanceReviewerDispatch, AcceptanceReviewerRunner,
    AcceptanceShellOutcome, AttestationStatus, BoxFuture, EvaluateAcceptanceGateInput, ParseSubagentAcceptanceOptions,
    ResolveAcceptancePolicyInput, SubagentAcceptanceMode, acceptance_reviewer_output_schema,
    compute_subagent_acceptance_policy_digest, evaluate_subagent_acceptance_gate, parse_acceptance_reviewer_verdict,
    parse_subagent_acceptance_attestation, parse_subagent_acceptance_input, parse_subagent_acceptance_record_v2,
    resolve_subagent_acceptance_policy, subagent_acceptance_record_is_monotonic,
};
use aiden_subagents::approval_v2::SubagentRunGrantV2;
use aiden_subagents::authority_v2::{
    CreateSubagentAuthorityV2Input, SubagentAuthorityV2, SubagentBudgetV2, SubagentCapabilitySetV2,
    create_subagent_authority_v2,
};
use aiden_subagents::contracts::{
    ParseSubagentToolRequestOptions, SubagentTaskResult, SubagentTaskStatus, parse_subagent_tool_request,
};
use aiden_subagents::effect_v2::DurableSubagentEffectStateV2;
use aiden_subagents::subagent_tool::{SubagentToolDeclarationOptions, create_subagent_tool};
use aiden_subagents::wire::{SubagentAcceptanceStatus, SubagentContextModeV2, SubagentExecutionModeV2, SubagentRole};
use serde_json::json;

fn make_authority(run_id: &str, execution: SubagentExecutionModeV2) -> SubagentAuthorityV2 {
    create_subagent_authority_v2(CreateSubagentAuthorityV2Input {
        grant_id: format!("grant-{run_id}"),
        tree_root_id: run_id.to_owned(),
        run_id: run_id.to_owned(),
        parent_run_id: None,
        depth: 1,
        authority_revision: 1,
        generation_id: "gen-acc-1".to_owned(),
        chat_id: "chat-acc".to_owned(),
        workspace_id: "ws-acc".to_owned(),
        workspace_revision: "a".repeat(64),
        owner_document_id: "doc-acc-1".to_owned(),
        provider_fingerprint: "b".repeat(64),
        model_fingerprint: "c".repeat(64),
        context_revision: "d".repeat(64),
        execution,
        context: SubagentContextModeV2::Fresh,
        thinking_level: "low".to_owned(),
        capabilities: SubagentCapabilitySetV2 {
            workspace_read: true,
            workspace_write: true,
            shell: true,
            web: false,
            delegation: false,
            mcp: Vec::new(),
        },
        budgets: SubagentBudgetV2 {
            deadline_ms: 60_000,
            max_turns: 24,
            max_tool_calls: 32,
            max_output_chars: 32_000,
            max_tokens: 128_000,
            max_launches: 8,
            max_depth: 2,
            max_active: 2,
            max_queued: 8,
            max_network_operations: 4,
        },
        expires_at: 9_999_999_999_999,
    })
    .expect("authority")
}

fn make_child_result(summary: &str) -> SubagentTaskResult {
    SubagentTaskResult {
        role: SubagentRole::Implementer,
        label: "Edit feature".to_owned(),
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

struct FakeShell {
    permission: String,
    approve: bool,
    pre_grant: Option<SubagentRunGrantV2>,
    outcome: AcceptanceShellOutcome,
    approvals: Arc<Mutex<usize>>,
    effects: Arc<Mutex<Vec<DurableSubagentEffectStateV2>>>,
}

impl AcceptanceHostShell for FakeShell {
    fn parent_permission(&self) -> &str {
        &self.permission
    }
    fn pre_granted_shell_run_grant(&self) -> Option<&SubagentRunGrantV2> {
        self.pre_grant.as_ref()
    }
    fn request_approval<'a>(&'a self, _command: &'a str) -> BoxFuture<'a, bool> {
        let approve = self.approve;
        let approvals = self.approvals.clone();
        Box::pin(async move {
            *approvals.lock().unwrap() += 1;
            approve
        })
    }
    fn run_shell<'a>(
        &'a self,
        _command: &'a str,
        _timeout_ms: u64,
    ) -> BoxFuture<'a, Result<AcceptanceShellOutcome, String>> {
        let out = self.outcome.clone();
        Box::pin(async move { Ok(out) })
    }
    fn finish_effect<'a>(&'a self, _effect_id: &'a str, state: DurableSubagentEffectStateV2) -> BoxFuture<'a, ()> {
        let effects = self.effects.clone();
        Box::pin(async move {
            effects.lock().unwrap().push(state);
        })
    }
}

struct FakeReviewer {
    verdict: serde_json::Value,
    seen: Arc<Mutex<Vec<AcceptanceReviewerDispatch>>>,
}

impl AcceptanceReviewerRunner for FakeReviewer {
    fn run_reviewer<'a>(
        &'a self,
        dispatch: AcceptanceReviewerDispatch,
    ) -> BoxFuture<'a, Result<SubagentTaskResult, String>> {
        let verdict = self.verdict.clone();
        let seen = self.seen.clone();
        Box::pin(async move {
            seen.lock().unwrap().push(dispatch);
            let mut r = make_child_result("Reviewed.");
            r.role = SubagentRole::Reviewer;
            r.structured_output = Some(verdict);
            r.structured_output_status = Some("valid".to_owned());
            Ok(r)
        })
    }
}

/// ts: parseSubagentAcceptanceInput and parseSubagentToolRequest fail closed on invalid, combined, or disabled inputs
#[test]
fn parse_acceptance_input_fails_closed() {
    let opts = Some(ParseSubagentAcceptanceOptions { allow_acceptance_gates: Some(true) });
    assert!(parse_subagent_acceptance_input(Some(&json!("checked")), Some(&json!("npm test")), opts.clone()).is_err());
    assert!(
        parse_subagent_tool_request(
            &json!({ "tasks": [{ "role": "implementer", "label": "Edit", "task": "Edit file", "acceptance": "checked" }] }),
            &ParseSubagentToolRequestOptions {
                allow_acceptance_gates: false,
                ..Default::default()
            }
        )
        .is_err()
    );

    let short_a = parse_subagent_acceptance_input(None, Some(&json!("npm test")), opts.clone())
        .expect("shorthand")
        .expect("some");
    let short_b = parse_subagent_acceptance_input(
        Some(&json!({ "mode": "verified", "verify": { "command": "npm test", "timeoutMs": 60_000 } })),
        None,
        opts.clone(),
    )
    .expect("explicit")
    .expect("some");
    assert_eq!(short_a.mode, SubagentAcceptanceMode::Verified);
    assert_eq!(
        compute_subagent_acceptance_policy_digest(SubagentAcceptanceMode::Verified, false, short_a.verify.as_ref()),
        compute_subagent_acceptance_policy_digest(SubagentAcceptanceMode::Verified, false, short_b.verify.as_ref()),
    );

    // Reject bidi, bad timeouts, bad output, schema without json, ReDoS pattern, unknown keys
    assert!(parse_subagent_acceptance_input(None, Some(&json!("npm test\u{202E}")), opts.clone()).is_err());
    assert!(
        parse_subagent_acceptance_input(None, Some(&json!({ "command": "npm test", "timeoutMs": 500 })), opts.clone())
            .is_err()
    );
    assert!(
        parse_subagent_acceptance_input(
            None,
            Some(&json!({ "command": "npm test", "timeoutMs": 120_001 })),
            opts.clone()
        )
        .is_err()
    );
    assert!(
        parse_subagent_acceptance_input(None, Some(&json!({ "command": "npm test", "output": "text" })), opts.clone())
            .is_err()
    );
    assert!(
        parse_subagent_acceptance_input(
            None,
            Some(&json!({ "command": "npm test", "schema": { "type": "object" } })),
            opts.clone()
        )
        .is_err()
    );
    assert!(
        parse_subagent_acceptance_input(Some(&json!({ "mode": "checked", "unknownField": true })), None, opts).is_err()
    );
}

/// ts: D7 role-inferred acceptance defaults and attestation parser enforce strict background writer review
#[test]
fn d7_role_inferred_defaults_and_attestation_parser() {
    for role in [SubagentRole::Scout, SubagentRole::Planner, SubagentRole::Reviewer] {
        let p = resolve_subagent_acceptance_policy(ResolveAcceptancePolicyInput {
            role,
            execution: SubagentExecutionModeV2::Background,
            workspace_write: false,
            shell: false,
            spec: None,
            enabled: true,
        });
        assert_eq!(p.mode, SubagentAcceptanceMode::None);
        assert!(!p.review_required);
    }

    let fg_writer = resolve_subagent_acceptance_policy(ResolveAcceptancePolicyInput {
        role: SubagentRole::Implementer,
        execution: SubagentExecutionModeV2::Foreground,
        workspace_write: true,
        shell: true,
        spec: None,
        enabled: true,
    });
    assert_eq!(fg_writer.mode, SubagentAcceptanceMode::Checked);
    assert!(!fg_writer.review_required);
    assert!(!fg_writer.explicit);

    let bg_writer = resolve_subagent_acceptance_policy(ResolveAcceptancePolicyInput {
        role: SubagentRole::Implementer,
        execution: SubagentExecutionModeV2::Background,
        workspace_write: true,
        shell: true,
        spec: None,
        enabled: true,
    });
    assert_eq!(bg_writer.mode, SubagentAcceptanceMode::Checked);
    assert!(bg_writer.review_required);

    assert_eq!(parse_subagent_acceptance_attestation("Summary\nACCEPTANCE: passed").status, AttestationStatus::Passed);
    let blocked = parse_subagent_acceptance_attestation("ACCEPTANCE: blocked - tests failed");
    assert!(blocked.present);
    assert_eq!(blocked.status, AttestationStatus::Blocked);
    assert_eq!(blocked.detail.as_deref(), Some("tests failed"));
    assert!(!parse_subagent_acceptance_attestation("All done without line").present);

    assert!(acceptance_reviewer_output_schema().is_object());
    assert_eq!(
        parse_acceptance_reviewer_verdict(&json!({ "verdict": "approve", "summary": "Looks good", "blockers": [] }))
            .map(|v| v.verdict),
        Some(AcceptanceReviewerDecision::Approve)
    );
    assert!(
        parse_acceptance_reviewer_verdict(&json!({ "verdict": "maybe", "summary": "Oops", "blockers": [] })).is_none()
    );
}

// Condensed check, not a 1:1 port (the TS "Round 2 security fixes…" case is ported in
// aiden-subagent-tools parity `subagent_acceptance_gate.rs`).
#[tokio::test]
async fn host_verify_gate_enforces_approval_cleanup_and_redacted_json() {
    let spec = parse_subagent_acceptance_input(
        None,
        Some(&json!({
            "command": "node verify.mjs",
            "timeoutMs": 5000,
            "output": "json",
            "schema": {
                "type": "object",
                "required": ["ok", "token"],
                "additionalProperties": false,
                "properties": {
                    "ok": { "type": "boolean" },
                    "token": { "type": "string" }
                }
            }
        })),
        Some(ParseSubagentAcceptanceOptions { allow_acceptance_gates: Some(true) }),
    )
    .unwrap()
    .unwrap();
    let policy = resolve_subagent_acceptance_policy(ResolveAcceptancePolicyInput {
        role: SubagentRole::Implementer,
        execution: SubagentExecutionModeV2::Foreground,
        workspace_write: true,
        shell: true,
        spec: Some(&spec),
        enabled: true,
    });

    // 1. Declined ask approval fails closed
    let auth = make_authority("run-ask-deny", SubagentExecutionModeV2::Foreground);
    let shell_deny = FakeShell {
        permission: "ask".to_owned(),
        approve: false,
        pre_grant: None,
        outcome: AcceptanceShellOutcome {
            outcome: "exited".to_owned(),
            exit_code: Some(0),
            stdout: String::new(),
            stderr: String::new(),
            cleanup_confirmed: true,
        },
        approvals: Arc::new(Mutex::new(0)),
        effects: Arc::new(Mutex::new(Vec::new())),
    };
    let denied = evaluate_subagent_acceptance_gate(EvaluateAcceptanceGateInput {
        policy: &policy,
        authority: &auth,
        child_id: "child-1",
        child_label: "Edit",
        original_task: "Edit file",
        child_result: make_child_result("ACCEPTANCE: passed"),
        host_shell: Some(&shell_deny),
        reviewer: None,
        enabled: true,
        shell_enabled: true,
        on_status: None,
        ledger: None,
    })
    .await;
    assert_eq!(denied.status, SubagentAcceptanceStatus::Rejected);
    assert_eq!(denied.result.status, SubagentTaskStatus::Failed);
    assert_eq!(*shell_deny.approvals.lock().unwrap(), 1);

    // 2. Approved ask shell validates JSON, redacts secret, marks host_gate provenance
    let auth2 = make_authority("run-ask-allow", SubagentExecutionModeV2::Foreground);
    let shell_ok = FakeShell {
        permission: "ask".to_owned(),
        approve: true,
        pre_grant: None,
        outcome: AcceptanceShellOutcome {
            outcome: "exited".to_owned(),
            exit_code: Some(0),
            stdout: json!({ "ok": true, "token": "sk-proj-1234567890abcdefghijklmnopqrstuvwxyz" }).to_string(),
            stderr: String::new(),
            cleanup_confirmed: true,
        },
        approvals: Arc::new(Mutex::new(0)),
        effects: Arc::new(Mutex::new(Vec::new())),
    };
    let approved = evaluate_subagent_acceptance_gate(EvaluateAcceptanceGateInput {
        policy: &policy,
        authority: &auth2,
        child_id: "child-2",
        child_label: "Edit",
        original_task: "Edit file",
        child_result: make_child_result("Child prose"),
        host_shell: Some(&shell_ok),
        reviewer: None,
        enabled: true,
        shell_enabled: true,
        on_status: None,
        ledger: None,
    })
    .await;
    assert_eq!(approved.status, SubagentAcceptanceStatus::Accepted);
    assert_eq!(approved.result.structured_output_source.as_deref(), Some("host_gate"));
    assert_eq!(approved.result.structured_output_status.as_deref(), Some("valid"));
    assert_eq!(approved.result.structured_output, Some(json!({ "ok": true, "token": "[REDACTED CREDENTIAL]" })));

    // 3. Pre-granted shell run grant skips duplicate prompt
    let auth3 = make_authority("run-pregranted", SubagentExecutionModeV2::Foreground);
    let pre = SubagentRunGrantV2::new(&auth3, GateAccess::Ask, None);
    assert!(pre.ensure(&auth3, GateAccess::Ask, || async { Ok(true) }).await);
    let shell_pre = FakeShell {
        permission: "ask".to_owned(),
        approve: false,
        pre_grant: Some(pre),
        outcome: AcceptanceShellOutcome {
            outcome: "exited".to_owned(),
            exit_code: Some(0),
            stdout: json!({ "ok": true, "token": "clean" }).to_string(),
            stderr: String::new(),
            cleanup_confirmed: true,
        },
        approvals: Arc::new(Mutex::new(0)),
        effects: Arc::new(Mutex::new(Vec::new())),
    };
    let pre_res = evaluate_subagent_acceptance_gate(EvaluateAcceptanceGateInput {
        policy: &policy,
        authority: &auth3,
        child_id: "child-3",
        child_label: "Edit",
        original_task: "Edit file",
        child_result: make_child_result("Child prose"),
        host_shell: Some(&shell_pre),
        reviewer: None,
        enabled: true,
        shell_enabled: true,
        on_status: None,
        ledger: None,
    })
    .await;
    assert_eq!(pre_res.status, SubagentAcceptanceStatus::Accepted);
    assert_eq!(*shell_pre.approvals.lock().unwrap(), 0);

    // 4. cleanup_confirmed == false fails closed and records Unknown effect
    let auth4 = make_authority("run-unconfirmed", SubagentExecutionModeV2::Foreground);
    let shell_unc = FakeShell {
        permission: "full".to_owned(),
        approve: true,
        pre_grant: None,
        outcome: AcceptanceShellOutcome {
            outcome: "exited".to_owned(),
            exit_code: Some(0),
            stdout: json!({ "ok": true, "token": "clean" }).to_string(),
            stderr: String::new(),
            cleanup_confirmed: false,
        },
        approvals: Arc::new(Mutex::new(0)),
        effects: Arc::new(Mutex::new(Vec::new())),
    };
    let unc = evaluate_subagent_acceptance_gate(EvaluateAcceptanceGateInput {
        policy: &policy,
        authority: &auth4,
        child_id: "child-4",
        child_label: "Edit",
        original_task: "Edit file",
        child_result: make_child_result("ACCEPTANCE: passed"),
        host_shell: Some(&shell_unc),
        reviewer: None,
        enabled: true,
        shell_enabled: true,
        on_status: None,
        ledger: None,
    })
    .await;
    assert_eq!(unc.status, SubagentAcceptanceStatus::Rejected);
    assert_eq!(shell_unc.effects.lock().unwrap().last(), Some(&DurableSubagentEffectStateV2::Unknown));
}

// Condensed check, not a 1:1 port. The TS "background runtime runs acceptance before worktree
// finalize…" and "Round 2 blast-radius fixes…" cases are ported 1:1 in
// `crates/aiden-subagent-tools/tests/parity/subagent_acceptance_gate.rs` (they need the
// production host verify shell).
#[tokio::test]
async fn independent_reviewer_monotonicity_and_prompt_cache_stability() {
    let policy = resolve_subagent_acceptance_policy(ResolveAcceptancePolicyInput {
        role: SubagentRole::Implementer,
        execution: SubagentExecutionModeV2::Background,
        workspace_write: true,
        shell: true,
        spec: None,
        enabled: true,
    });
    assert!(policy.review_required);

    let seen = Arc::new(Mutex::new(Vec::new()));
    let reviewer = FakeReviewer {
        verdict: json!({ "verdict": "approve", "summary": "Changes match task", "blockers": [] }),
        seen: seen.clone(),
    };
    let mut progress = Vec::new();
    let eval = evaluate_subagent_acceptance_gate(EvaluateAcceptanceGateInput {
        policy: &policy,
        authority: &make_authority("run-rev-ok", SubagentExecutionModeV2::Background),
        child_id: "child-rev-1",
        child_label: "Edit feature",
        original_task: "Add feature",
        child_result: make_child_result("Implemented feature\nACCEPTANCE: passed"),
        host_shell: None,
        reviewer: Some(&reviewer),
        enabled: true,
        shell_enabled: true,
        on_status: Some(&mut |st| progress.push(st)),
        ledger: None,
    })
    .await;
    assert_eq!(eval.status, SubagentAcceptanceStatus::Accepted);
    assert_eq!(
        progress,
        vec![
            SubagentAcceptanceStatus::Pending,
            SubagentAcceptanceStatus::PendingReview,
            SubagentAcceptanceStatus::Accepted,
        ]
    );
    let disp = &seen.lock().unwrap()[0];
    assert!(disp.authority.capabilities.workspace_read);
    assert!(!disp.authority.capabilities.workspace_write);
    assert!(!disp.authority.capabilities.shell);
    assert!(!disp.authority.capabilities.web);
    assert!(!disp.authority.capabilities.delegation);
    assert!(disp.authority.capabilities.mcp.is_empty());
    assert!(disp.request.task.contains("SECURITY BOUNDARY"));

    // Digest-only acceptance record monotonicity
    let r1 = parse_subagent_acceptance_record_v2(&json!({
        "version": 1,
        "runId": "run-rev-ok",
        "chatId": "chat-acc",
        "workspaceId": "ws-acc",
        "mode": "attested",
        "reviewRequired": true,
        "policyDigest": policy.policy_digest,
        "status": "pending",
        "updatedAt": 100
    }))
    .expect("r1");
    let r2 = parse_subagent_acceptance_record_v2(&json!({
        "version": 1,
        "runId": "run-rev-ok",
        "chatId": "chat-acc",
        "workspaceId": "ws-acc",
        "mode": "attested",
        "reviewRequired": true,
        "policyDigest": policy.policy_digest,
        "status": "accepted",
        "updatedAt": 200
    }))
    .expect("r2");
    assert!(subagent_acceptance_record_is_monotonic(&r1, &r2));
    assert!(!subagent_acceptance_record_is_monotonic(&r2, &r1));

    // Tool schema prompt-cache stability
    let exec = Arc::new(|_| {
        Box::pin(async { Ok("ok".to_owned()) })
            as std::pin::Pin<Box<dyn std::future::Future<Output = Result<String, String>> + Send>>
    });
    let opts =
        SubagentToolDeclarationOptions { background_declared: true, worktree_declared: true, ..Default::default() };
    let s1 = create_subagent_tool(exec.clone(), Vec::new(), true, Vec::new(), true, false, None, opts.clone());
    let s2 = create_subagent_tool(exec, Vec::new(), true, Vec::new(), true, false, None, opts);
    assert_eq!(s1.parameters, s2.parameters);
    assert_eq!(s1.description, s2.description);
}

mod reviewer_v2 {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    use aiden_subagents::acceptance::{
        BoxFuture, EvaluateSubagentAcceptanceInput, EvaluateSubagentAcceptanceOutcome, ResolveAcceptancePolicyInput,
        ResolvedSubagentAcceptancePolicy, SubagentAcceptanceReviewerDispatchInput, SubagentAcceptanceReviewerRunnerV2,
        evaluate_subagent_acceptance_gate_v2, resolve_subagent_acceptance_policy,
    };
    use aiden_subagents::contracts::{SubagentTaskResult, SubagentTaskStatus};
    use aiden_subagents::wire::{SubagentAcceptanceStatus, SubagentExecutionModeV2, SubagentRole};
    use serde_json::json;
    use tokio_util::sync::CancellationToken;

    use super::{make_authority, make_child_result};

    type ReviewFn = Box<dyn Fn(SubagentAcceptanceReviewerDispatchInput) -> SubagentTaskResult + Send + Sync>;

    struct Reviewer(ReviewFn);

    impl SubagentAcceptanceReviewerRunnerV2 for Reviewer {
        fn run<'a>(
            &'a self,
            input: SubagentAcceptanceReviewerDispatchInput,
        ) -> BoxFuture<'a, Result<SubagentTaskResult, String>> {
            let out = (self.0)(input);
            Box::pin(async move { Ok(out) })
        }
    }

    fn reviewer_result(
        status: SubagentTaskStatus,
        output_status: &str,
        output: Option<serde_json::Value>,
    ) -> SubagentTaskResult {
        let mut r = make_child_result("Implemented feature\nACCEPTANCE: passed");
        r.role = SubagentRole::Reviewer;
        r.status = status;
        r.structured_output_status = Some(output_status.to_owned());
        r.structured_output = output;
        r
    }

    async fn evaluate(
        policy: &ResolvedSubagentAcceptancePolicy,
        run_id: &str,
        child_id: &str,
        signal: CancellationToken,
        reviewer: ReviewFn,
        on_status: Option<Arc<Mutex<Vec<SubagentAcceptanceStatus>>>>,
    ) -> EvaluateSubagentAcceptanceOutcome {
        evaluate_subagent_acceptance_gate_v2(EvaluateSubagentAcceptanceInput {
            policy: policy.clone(),
            authority: make_authority(run_id, SubagentExecutionModeV2::Background),
            child_id: child_id.to_owned(),
            child_label: "Edit feature".to_owned(),
            original_task: "Add feature".to_owned(),
            child_result: make_child_result("Implemented feature\nACCEPTANCE: passed"),
            workspace_root: "/tmp/aiden-acc-rev".to_owned(),
            thinking_level: "low".to_owned(),
            worktree_summary: None,
            lsp_blocker_count: None,
            lsp_blockers: None,
            signal,
            host_verifier: None,
            run_reviewer: Some(Arc::new(Reviewer(reviewer))),
            run_watchdog_boundary: None,
            on_milestone: None,
            on_acceptance_status: on_status.map(|events| {
                Arc::new(move |s| events.lock().unwrap().push(s)) as aiden_subagents::acceptance::AcceptanceStatusFn
            }),
            on_watchdog_status: None,
            record_acceptance: None,
            enabled: true,
            shell_enabled: false,
            lsp_prepass_enabled: true,
            now: Arc::new(|| 1_000),
            random_uuid: Arc::new(|| uuid::Uuid::new_v4().to_string()),
        })
        .await
    }

    /// ts: independent read-only reviewer enforces isolation, zero recursion, abort propagation, and strict verdict checks
    #[tokio::test]
    async fn independent_read_only_reviewer_enforces_isolation_zero_recursion_abort_and_strict_verdicts() {
        let policy = resolve_subagent_acceptance_policy(ResolveAcceptancePolicyInput {
            role: SubagentRole::Implementer,
            execution: SubagentExecutionModeV2::Background,
            workspace_write: true,
            shell: true,
            spec: None,
            enabled: true,
        });
        assert!(policy.review_required);

        // 1. Approving reviewer receives strictly read-only authority and acceptance: none.
        let seen: Arc<Mutex<Vec<SubagentAcceptanceReviewerDispatchInput>>> = Arc::default();
        let progress: Arc<Mutex<Vec<SubagentAcceptanceStatus>>> = Arc::default();
        let seen_c = Arc::clone(&seen);
        let approved = evaluate(
            &policy,
            "run-rev-ok",
            "child-rev-1",
            CancellationToken::new(),
            Box::new(move |dispatch| {
                seen_c.lock().unwrap().push(dispatch);
                reviewer_result(
                    SubagentTaskStatus::Completed,
                    "valid",
                    Some(json!({ "verdict": "approve", "summary": "Changes match task", "blockers": [] })),
                )
            }),
            Some(Arc::clone(&progress)),
        )
        .await;
        assert_eq!(approved.status, SubagentAcceptanceStatus::Accepted);
        assert_eq!(approved.result.status, SubagentTaskStatus::Completed);
        assert_eq!(
            *progress.lock().unwrap(),
            vec![
                SubagentAcceptanceStatus::Pending,
                SubagentAcceptanceStatus::PendingReview,
                SubagentAcceptanceStatus::Accepted
            ]
        );
        {
            let seen = seen.lock().unwrap();
            assert_eq!(seen.len(), 1);
            let dispatch = &seen[0];
            assert!(dispatch.authority.capabilities.workspace_read);
            assert!(!dispatch.authority.capabilities.workspace_write);
            assert!(!dispatch.authority.capabilities.shell);
            assert!(!dispatch.authority.capabilities.web);
            assert!(!dispatch.authority.capabilities.delegation);
            assert!(dispatch.authority.capabilities.mcp.is_empty());
            assert_eq!(
                dispatch.request.acceptance.as_ref().and_then(|a| a.get("mode")).and_then(|m| m.as_str()),
                Some("none")
            );
            assert!(dispatch.request.task.contains("SECURITY BOUNDARY"));
        }

        // 2. Rejecting reviewer surfaces blockers and rejects acceptance.
        let rejected = evaluate(
            &policy,
            "run-rev-reject",
            "child-rev-2",
            CancellationToken::new(),
            Box::new(|_| {
                reviewer_result(
                    SubagentTaskStatus::Completed,
                    "valid",
                    Some(json!({
                        "verdict": "reject",
                        "summary": "Missing regression test",
                        "blockers": ["Add unit test for empty input"]
                    })),
                )
            }),
            None,
        )
        .await;
        assert_eq!(rejected.status, SubagentAcceptanceStatus::Rejected);
        assert_eq!(rejected.result.status, SubagentTaskStatus::Failed);
        assert!(
            rejected
                .result
                .acceptance_blockers
                .as_ref()
                .is_some_and(|b| b.iter().any(|b| b.contains("Add unit test for empty input")))
        );

        // 2b. Approving reviewer with non-empty blockers MUST still be rejected!
        let contradictory = evaluate(
            &policy,
            "run-rev-contradict",
            "child-rev-2b",
            CancellationToken::new(),
            Box::new(|_| {
                reviewer_result(
                    SubagentTaskStatus::Completed,
                    "valid",
                    Some(json!({
                        "verdict": "approve",
                        "summary": "Approved with caveat",
                        "blockers": ["Unresolved race condition"]
                    })),
                )
            }),
            None,
        )
        .await;
        assert_eq!(contradictory.status, SubagentAcceptanceStatus::Rejected);
        assert_eq!(contradictory.result.status, SubagentTaskStatus::Failed);

        // 3. Aborted signal propagates to reviewer and fails closed.
        let controller = CancellationToken::new();
        let observed_abort = Arc::new(AtomicBool::new(false));
        let (ctl, observed) = (controller.clone(), Arc::clone(&observed_abort));
        let aborted = evaluate(
            &policy,
            "run-rev-abort",
            "child-rev-3",
            controller,
            Box::new(move |d| {
                ctl.cancel();
                observed.store(d.signal.is_cancelled(), Ordering::SeqCst);
                reviewer_result(SubagentTaskStatus::Interrupted, "missing", None)
            }),
            None,
        )
        .await;
        assert!(observed_abort.load(Ordering::SeqCst));
        assert_eq!(aborted.status, SubagentAcceptanceStatus::Rejected);
    }
}

mod store_v2 {
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    use aiden_subagents::acceptance::{parse_subagent_acceptance_record_v2, subagent_acceptance_record_is_monotonic};
    use aiden_subagents::run_store_io::{
        BoxStorageFuture, SubagentRunStoreFailure, SubagentRunStoreReadResult, SubagentRunStoreStorage,
        SubagentRunStoreStorageError,
    };
    use aiden_subagents::run_store_v2::{SubagentRunStoreV2, SubagentRunStoreV2Options};
    use aiden_subagents::wire::{
        SubagentAcceptanceStatus, SubagentMilestoneKind, SubagentRunSnapshot, adapt_subagent_run_snapshot_v2_to_v1,
        parse_subagent_run_snapshot_v2, subagent_run_snapshot_progresses,
    };
    use serde_json::{Value, json};

    /// `MemoryFileStorage`: one in-memory file with generation-checked writes.
    #[derive(Default)]
    struct FileState {
        contents: Option<Vec<u8>>,
        generation: u64,
    }

    struct MemoryFileStorage(Arc<Mutex<FileState>>);

    fn generation_of(state: &FileState) -> String {
        if state.contents.is_some() { format!("{:x}-1-1-1-1-1-1-1-1", state.generation) } else { "missing".to_owned() }
    }

    impl SubagentRunStoreStorage for MemoryFileStorage {
        fn cleanup(&self) -> BoxStorageFuture<'_, bool> {
            Box::pin(async { Ok(false) })
        }
        fn read(&self) -> BoxStorageFuture<'_, SubagentRunStoreReadResult> {
            Box::pin(async {
                let st = self.0.lock().unwrap();
                Ok(match &st.contents {
                    None => SubagentRunStoreReadResult::Missing,
                    Some(c) => SubagentRunStoreReadResult::Data { contents: c.clone(), generation: generation_of(&st) },
                })
            })
        }
        fn write<'a>(&'a self, expected: &'a str, contents: &'a str) -> BoxStorageFuture<'a, String> {
            Box::pin(async move {
                let mut st = self.0.lock().unwrap();
                if expected != generation_of(&st) {
                    return Err(SubagentRunStoreStorageError::new(SubagentRunStoreFailure::DestinationChanged));
                }
                st.contents = Some(contents.as_bytes().to_vec());
                st.generation += 1;
                Ok(generation_of(&st))
            })
        }
        fn sync_directory(&self) -> BoxStorageFuture<'_, ()> {
            Box::pin(async { Ok(()) })
        }
        fn close(&self) -> BoxStorageFuture<'_, ()> {
            Box::pin(async { Ok(()) })
        }
    }

    fn make_snapshot_v2(overrides: Value) -> Value {
        let mut base = json!({
            "version": 2,
            "runId": "run-acc-1",
            "groupId": "group-acc-1",
            "childId": "child-acc-1",
            "chatId": "chat-acc",
            "workspaceId": "ws-acc",
            "generationId": "gen-acc-1",
            "depth": 1,
            "execution": "background",
            "context": "fresh",
            "authorityRevision": 1,
            "role": "implementer",
            "label": "Edit feature",
            "taskPreview": "Implement changes",
            "state": "running",
            "activity": "Composing",
            "modelId": "model-1",
            "startedAt": 1_000,
            "updatedAt": 2_000,
            "revision": 2,
            "turns": 1,
            "tools": 2,
            "tokens": 500,
            "milestones": ["reading"],
            "warnings": []
        });
        for (k, v) in overrides.as_object().unwrap() {
            base[k] = v.clone();
        }
        base
    }

    fn store(state: &Arc<Mutex<FileState>>) -> SubagentRunStoreV2 {
        let state = Arc::clone(state);
        SubagentRunStoreV2::new(
            PathBuf::from("/tmp/aiden-acc-store-mem"),
            SubagentRunStoreV2Options {
                storage_factory: Some(Arc::new(move |_| Arc::new(MemoryFileStorage(Arc::clone(&state))))),
                ..SubagentRunStoreV2Options::default()
            },
        )
    }

    fn record(status: &str, updated_at: i64) -> Value {
        json!({
            "version": 1,
            "runId": "run-1",
            "chatId": "chat-acc",
            "workspaceId": "ws-acc",
            "policyDigest": "a".repeat(64),
            "mode": "verified",
            "reviewRequired": true,
            "status": status,
            "updatedAt": updated_at
        })
    }

    /// ts: V2 snapshot monotonicity, V1 rollback stripping, and V2 store acceptanceRecords persistence + deleteChat purge
    #[tokio::test]
    async fn v2_snapshot_monotonicity_v1_rollback_stripping_and_store_acceptance_records_persistence_and_purge() {
        // 1. V2 snapshot monotonicity and V1 rollback stripping.
        let s1 = parse_subagent_run_snapshot_v2(&make_snapshot_v2(
            json!({ "revision": 2, "milestones": ["reading", "verifying"], "acceptanceStatus": "pending" }),
        ));
        let s2 = parse_subagent_run_snapshot_v2(&make_snapshot_v2(
            json!({ "revision": 3, "milestones": ["reading", "verifying"], "acceptanceStatus": "pending_review" }),
        ));
        let s3 = parse_subagent_run_snapshot_v2(&make_snapshot_v2(json!({
            "revision": 4,
            "state": "completed",
            "finishedAt": 3_000,
            "milestones": ["reading", "verifying"],
            "acceptanceStatus": "accepted"
        })));
        let regressed = parse_subagent_run_snapshot_v2(&make_snapshot_v2(json!({
            "revision": 5,
            "state": "completed",
            "finishedAt": 3_500,
            "milestones": ["reading", "verifying"],
            "acceptanceStatus": "pending"
        })));
        let (Some(s1), Some(s2), Some(s3), Some(regressed)) = (s1, s2, s3, regressed) else {
            panic!("snapshots must parse");
        };
        let wrap = |s: &aiden_subagents::wire::SubagentRunSnapshotV2| SubagentRunSnapshot::V2(Box::new(s.clone()));
        assert!(subagent_run_snapshot_progresses(&wrap(&s1), &wrap(&s2)));
        assert!(subagent_run_snapshot_progresses(&wrap(&s2), &wrap(&s3)));
        assert!(!subagent_run_snapshot_progresses(&wrap(&s3), &wrap(&regressed)));

        let v1 = adapt_subagent_run_snapshot_v2_to_v1(&s3).expect("v1 adapter");
        let v1_json = serde_json::to_value(&v1).unwrap();
        assert!(v1_json.get("acceptanceStatus").is_none());
        assert_eq!(v1.milestones, Some(vec![SubagentMilestoneKind::Reading]));

        // 2. V2 store backward compatibility (legacy file without acceptanceRecords) + monotonic
        //    upsert + deleteChat purge.
        let state = Arc::new(Mutex::new(FileState::default()));
        {
            let seed = json!({
                "version": 2,
                "storeRevision": 1,
                "migration": {
                    "status": "committed",
                    "adapterVersion": 1,
                    "source": "missing",
                    "sourceGeneration": "missing",
                    "sourceSha256": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
                    "migratedAt": 1
                },
                "snapshots": [],
                "manifests": [],
                "approvals": [],
                "effects": [],
                "backgroundRuns": [],
                "pendingChatDeletions": [],
                "deletionTransactions": []
            });
            let mut st = state.lock().unwrap();
            st.contents = Some(format!("{}\n", serde_json::to_string_pretty(&seed).unwrap()).into_bytes());
            st.generation += 1;
        }
        let first = store(&state);
        first.initialize().await.unwrap();
        assert!(first.list_acceptance_records_by_chat("chat-acc").await.unwrap().is_empty());

        let rec_pending = parse_subagent_acceptance_record_v2(&record("pending", 1_000));
        let rec_accepted = parse_subagent_acceptance_record_v2(&record("accepted", 2_000));
        let (Some(rec_pending), Some(rec_accepted)) = (rec_pending, rec_accepted) else {
            panic!("records must parse");
        };
        assert!(subagent_acceptance_record_is_monotonic(&rec_pending, &rec_accepted));
        assert!(!subagent_acceptance_record_is_monotonic(&rec_accepted, &rec_pending));

        assert_eq!(
            first.upsert_acceptance_record(rec_pending.clone()).await.unwrap().status,
            SubagentAcceptanceStatus::Pending
        );
        assert_eq!(
            first.upsert_acceptance_record(rec_accepted).await.unwrap().status,
            SubagentAcceptanceStatus::Accepted
        );
        // Regressing status must be rejected monotonically.
        let regress = first.upsert_acceptance_record(rec_pending).await.expect_err("regression rejected");
        assert!(regress.0.to_lowercase().contains("moved backward"), "{}", regress.0);
        assert_eq!(
            first.get_acceptance_record("run-1").await.unwrap().map(|r| r.status),
            Some(SubagentAcceptanceStatus::Accepted)
        );

        // Reload from storage verifies persistence.
        let reloaded = store(&state);
        reloaded.initialize().await.unwrap();
        assert_eq!(
            reloaded.get_acceptance_record("run-1").await.unwrap().map(|r| r.status),
            Some(SubagentAcceptanceStatus::Accepted)
        );

        // deleteChat purges acceptanceRecords even when backgroundRuns is empty!
        reloaded.delete_chat("chat-acc").await.unwrap();
        assert!(reloaded.list_acceptance_records_by_chat("chat-acc").await.unwrap().is_empty());
    }
}

mod foreground_supervisor {
    use std::sync::Arc;

    use aiden_subagents::acceptance::BoxFuture;
    use aiden_subagents::contracts::{ParseSubagentToolRequestOptions, SubagentTaskResult};
    use aiden_subagents::subagent_tool::{SubagentToolDeclarationOptions, create_subagent_tool};
    use aiden_subagents::supervisor::{
        PrepareSupervisorRunInput, PreparedSubagentRunV2, SubagentSupervisor, SubagentSupervisorConfig,
        SubagentTimeLimit, SupervisorChildInput, SupervisorHooks, SupervisorPolicy,
    };
    use aiden_subagents::wire::SubagentExecutionModeV2;
    use serde_json::json;

    use super::{make_authority, make_child_result};

    /// `new SubagentSupervisor({ ..., runChild })`: the run is prepared with a V2 authority, as
    /// TS's supervisor mints one for every prepared run.
    struct Hooks {
        child: Arc<dyn Fn() -> Result<SubagentTaskResult, String> + Send + Sync>,
    }

    impl SupervisorHooks for Hooks {
        fn prepare_run_v2<'a>(
            &'a self,
            input: PrepareSupervisorRunInput,
        ) -> BoxFuture<'a, Result<PreparedSubagentRunV2, String>> {
            Box::pin(async move {
                // TS the supervisor mints its V2 authorities with `treeRootId: identity.groupId`.
                let mut authority = make_authority(&input.identity.run_id, SubagentExecutionModeV2::Foreground);
                authority.tree_root_id = input.identity.group_id.clone();
                Ok(PreparedSubagentRunV2 { authority: Some(authority), ..PreparedSubagentRunV2::default() })
            })
        }
        fn run_child<'a>(&'a self, _input: SupervisorChildInput) -> BoxFuture<'a, Result<SubagentTaskResult, String>> {
            let out = (self.child)();
            Box::pin(async move { out })
        }
    }

    fn config(generation_id: &str, chat_id: &str, workspace_id: &str) -> SubagentSupervisorConfig {
        SubagentSupervisorConfig {
            generation_id: generation_id.to_owned(),
            chat_id: chat_id.to_owned(),
            workspace_id: workspace_id.to_owned(),
            provider_id: "test-provider".to_owned(),
            model_id: "test-model".to_owned(),
            thinking_level: "low".to_owned(),
            default_execution: SubagentExecutionModeV2::Foreground,
            policy: SupervisorPolicy::default(),
            clock: None,
            now_f64: None,
            uuid_fn: None,
            projector: None,
            health_metrics: None,
            on_live_snapshots: None,
            on_live_transcript: None,
        }
    }

    /// ts: foreground supervisor enforces checked attestation and tool schema stays prompt-cache stable
    #[tokio::test]
    async fn foreground_supervisor_enforces_checked_attestation_and_tool_schema_stays_prompt_cache_stable() {
        // 1. Prompt-cache stability: static schema is identical across invocations.
        let exec = Arc::new(|_| {
            Box::pin(async { Ok("ok".to_owned()) })
                as std::pin::Pin<Box<dyn std::future::Future<Output = Result<String, String>> + Send>>
        });
        let declaration = SubagentToolDeclarationOptions {
            background_declared: true,
            structured_output_declared: true,
            acceptance_gates_declared: true,
            ..Default::default()
        };
        let tool1 =
            create_subagent_tool(exec.clone(), Vec::new(), true, Vec::new(), true, false, None, declaration.clone());
        let tool2 = create_subagent_tool(exec, Vec::new(), true, Vec::new(), true, false, None, declaration);
        assert_eq!(
            serde_json::to_string(&tool1.parameters).unwrap(),
            serde_json::to_string(&tool2.parameters).unwrap()
        );
        assert_eq!(tool1.description, tool2.description);
        let task_props = &tool1.parameters["properties"]["tasks"]["items"]["properties"];
        assert!(task_props.get("acceptance").is_some());
        assert!(task_props.get("gate").is_some());

        // 2. Foreground writer missing ACCEPTANCE: passed fails closed under explicit checked policy.
        let supervisor = SubagentSupervisor::new(
            config("gen-fg-1", "chat-acc", "ws-acc"),
            Arc::new(Hooks { child: Arc::new(|| Ok(make_child_result("I edited the file without attestation."))) }),
        );
        let missing_attestation = supervisor
            .execute_input(
                &json!({ "tasks": [{ "role": "implementer", "label": "Edit", "task": "Edit file", "acceptance": "checked" }] }),
                ParseSubagentToolRequestOptions::default(),
            )
            .await
            .unwrap();
        assert!(missing_attestation.contains("Acceptance: rejected"), "{missing_attestation}");
        assert!(missing_attestation.to_lowercase().contains("failed"));

        // 3. Bot supervisor rejects acceptance/gate fail-closed.
        let bot_supervisor = SubagentSupervisor::new(
            config("gen-bot-acc", "chat-bot-acc", "ws-bot-acc"),
            Arc::new(Hooks { child: Arc::new(|| panic!("should not run")) }),
        )
        .with_time_limit(SubagentTimeLimit::Bot);
        let refused = bot_supervisor
            .execute_input(
                &json!({ "tasks": [{ "role": "scout", "label": "Bot Scout", "task": "Check", "acceptance": "checked" }] }),
                ParseSubagentToolRequestOptions::default(),
            )
            .await
            .expect_err("bot acceptance refused");
        assert!(refused.to_lowercase().contains("unavailable"), "{refused}");
    }
}
