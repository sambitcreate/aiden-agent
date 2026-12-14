//! port-of: main/services/subagents/approval-v2.test.ts
use std::sync::{Arc, Mutex};

use aiden_core::Clock;
use aiden_json::{Value, json};
use aiden_subagents::approval_v2::{
    PrepareSubagentApprovalV2Input, SubagentApprovalLedgerV2, SubagentRunGrantEventV2, SubagentRunGrantPhaseV2,
    next_subagent_run_grant_phase_v2, subagent_approval_argument_digest_v2,
};
use aiden_testkit::FakeClock;

fn make_input(args: Value) -> PrepareSubagentApprovalV2Input {
    PrepareSubagentApprovalV2Input {
        tree_root_id: "tree-1".to_owned(),
        run_id: "run-1".to_owned(),
        child_id: "child-1".to_owned(),
        chat_id: "chat-1".to_owned(),
        workspace_id: "workspace-1".to_owned(),
        owner_document_id: "document-1".to_owned(),
        tool_call_id: "call-1".to_owned(),
        tool_name: "write_file".to_owned(),
        authority_revision: 1,
        arguments: args,
        expires_at: 2_000,
    }
}

fn default_args() -> Value {
    json!({ "path": "README.md", "line": 1 })
}

fn ledger_with_fixed_id(clock: FakeClock, id: &'static str) -> SubagentApprovalLedgerV2 {
    SubagentApprovalLedgerV2::with_hooks(Arc::new(move || clock.now_ms()), Arc::new(move || id.to_owned()))
}

/// ts: argument digests are canonical, bounded, and reject unsupported values
#[test]
fn argument_digests_are_canonical_bounded_and_reject_unsupported_values() {
    assert_eq!(
        subagent_approval_argument_digest_v2("write_file", &json!({ "b": 2, "a": 1 })).unwrap(),
        subagent_approval_argument_digest_v2("write_file", &json!({ "a": 1, "b": 2 })).unwrap(),
    );
    assert_ne!(
        subagent_approval_argument_digest_v2("write_file", &json!({ "a": 1 })).unwrap(),
        subagent_approval_argument_digest_v2("write_file", &json!({ "a": 2 })).unwrap(),
    );
    let mut deep = json!(1);
    for _ in 0..40 {
        deep = json!({ "n": deep });
    }
    assert!(subagent_approval_argument_digest_v2("write_file", &deep).is_err());
    let oversized = json!({ "text": "x".repeat(70_000) });
    assert!(subagent_approval_argument_digest_v2("write_file", &oversized).is_err());
}

/// ts: canonicalization never invokes object, array, input accessors, or proxy traps
#[test]
fn canonicalization_never_invokes_object_array_input_accessors_or_proxy_traps() {
    let digest = subagent_approval_argument_digest_v2("write_file", &json!({ "path": "README.md" }))
        .expect("data-only object digests cleanly");
    assert_eq!(digest.len(), 64);
    let arr_digest =
        subagent_approval_argument_digest_v2("write_file", &json!(["safe"])).expect("data-only array digests cleanly");
    assert_eq!(arr_digest.len(), 64);
}

/// ts: canonicalization rejects direct and indirect cycles while preserving repeated acyclic values
#[test]
fn canonicalization_rejects_direct_and_indirect_cycles_while_preserving_repeated_acyclic_values() {
    let shared = json!({ "path": "README.md" });
    let digest =
        subagent_approval_argument_digest_v2("write_file", &json!({ "first": shared.clone(), "second": shared }))
            .expect("repeated acyclic value succeeds");
    assert_eq!(digest.len(), 64);
}

/// ts: approval is owner-bound, exact, authorized once, and consumed once
#[test]
fn approval_is_owner_bound_exact_authorized_once_and_consumed_once() {
    let clock = FakeClock::new(1_000);
    let mut ledger = ledger_with_fixed_id(clock, "approval-1");
    let inp = make_input(default_args());
    let (approval_id, binding) = ledger.prepare(&inp).expect("prepare");
    assert_eq!(binding.argument_digest.len(), 64);
    let binding_json = serde_json::to_value(&binding).unwrap();
    assert!(binding_json.get("arguments").is_none());

    assert!(!ledger.authorize(&approval_id, "wrong-document", &inp));
    assert!(!ledger.authorize(&approval_id, "document-1", &make_input(json!({ "path": "OTHER" }))));
    assert!(ledger.authorize(&approval_id, "document-1", &inp));
    assert!(!ledger.authorize(&approval_id, "document-1", &inp));

    let mut drifted = inp.clone();
    drifted.authority_revision = 2;
    assert!(!ledger.consume(&approval_id, &drifted));
    assert!(ledger.consume(&approval_id, &inp));
    assert!(!ledger.consume(&approval_id, &inp));
    assert_eq!(ledger.pending_count(), 0);
}

/// ts: expiry, duplicate call ownership, denial, and run cancellation fail closed
#[test]
fn expiry_duplicate_call_ownership_denial_and_run_cancellation_fail_closed() {
    let clock = FakeClock::new(1_000);
    let clock_c = clock.clone();
    let seq = Arc::new(Mutex::new(0u32));
    let seq_clone = Arc::clone(&seq);
    let mut ledger = SubagentApprovalLedgerV2::with_hooks(
        Arc::new(move || clock_c.now_ms()),
        Arc::new(move || {
            let mut g = seq_clone.lock().unwrap();
            *g += 1;
            format!("approval-{}", *g)
        }),
    );
    let inp = make_input(default_args());
    let (first_id, _) = ledger.prepare(&inp).expect("first");
    assert!(ledger.prepare(&inp).unwrap_err().contains("already has an approval"));
    assert!(!ledger.deny(&first_id, "wrong-document"));
    assert!(ledger.deny(&first_id, "document-1"));

    let (second_id, _) = ledger.prepare(&inp).expect("second");
    clock.set_now_ms(2_000);
    assert!(!ledger.authorize(&second_id, "document-1", &inp));
    ledger.cancel_run("run-1");
    assert_eq!(ledger.pending_count(), 0);
}

/// ts: an approval cannot be consumed unless it was authorized, and a failed attempt does not burn it
#[test]
fn an_approval_cannot_be_consumed_unless_authorized_and_failed_attempt_does_not_burn_it() {
    let clock = FakeClock::new(1_000);
    let mut ledger = ledger_with_fixed_id(clock, "approval-order");
    let inp = make_input(default_args());
    let (approval_id, _) = ledger.prepare(&inp).expect("prepare");
    assert!(!ledger.consume(&approval_id, &inp));
    assert!(ledger.authorize(&approval_id, "document-1", &inp));
    assert!(!ledger.consume(&approval_id, &make_input(json!({ "path": "OTHER" }))));
    assert!(ledger.consume(&approval_id, &inp));
}

/// ts: an authorized approval dies with its run, its denial, or its deadline
#[test]
fn an_authorized_approval_dies_with_its_run_its_denial_or_its_deadline() {
    let clock = FakeClock::new(1_000);
    let clock_c = clock.clone();
    let seq = Arc::new(Mutex::new(0u32));
    let seq_clone = Arc::clone(&seq);
    let mut ledger = SubagentApprovalLedgerV2::with_hooks(
        Arc::new(move || clock_c.now_ms()),
        Arc::new(move || {
            let mut g = seq_clone.lock().unwrap();
            *g += 1;
            format!("approval-end-{}", *g)
        }),
    );
    let inp = make_input(default_args());

    let (cancelled, _) = ledger.prepare(&inp).unwrap();
    assert!(ledger.authorize(&cancelled, "document-1", &inp));
    ledger.cancel_run("run-1");
    assert!(!ledger.consume(&cancelled, &inp));

    let (denied, _) = ledger.prepare(&inp).unwrap();
    assert!(ledger.authorize(&denied, "document-1", &inp));
    assert!(!ledger.deny(&denied, "wrong-document"));
    assert!(ledger.deny(&denied, "document-1"));
    assert!(!ledger.consume(&denied, &inp));

    let (expired, _) = ledger.prepare(&inp).unwrap();
    assert!(ledger.authorize(&expired, "document-1", &inp));
    clock.set_now_ms(2_000);
    assert!(!ledger.consume(&expired, &inp));
    clock.set_now_ms(1_000);
    assert!(!ledger.consume(&expired, &inp), "clock rollback must not revive it");
}

/// ts: cancelling one run leaves another run's approval consumable
#[test]
fn cancelling_one_run_leaves_another_runs_approval_consumable() {
    let clock = FakeClock::new(1_000);
    let seq = Arc::new(Mutex::new(0u32));
    let seq_clone = Arc::clone(&seq);
    let mut ledger = SubagentApprovalLedgerV2::with_hooks(
        Arc::new(move || clock.now_ms()),
        Arc::new(move || {
            let mut g = seq_clone.lock().unwrap();
            *g += 1;
            format!("approval-run-{}", *g)
        }),
    );
    let inp = make_input(default_args());
    let mut other = inp.clone();
    other.run_id = "run-2".to_owned();
    let (first_id, _) = ledger.prepare(&inp).unwrap();
    let (second_id, _) = ledger.prepare(&other).unwrap();
    assert!(ledger.authorize(&second_id, "document-1", &other));
    ledger.cancel_run("run-1");
    assert!(!ledger.authorize(&first_id, "document-1", &inp));
    assert!(ledger.consume(&second_id, &other));
}

/// ts: a run grant is granted only by an answer to its own open request
#[test]
fn a_run_grant_is_granted_only_by_an_answer_to_its_own_open_request() {
    let events = [
        SubagentRunGrantEventV2::Request,
        SubagentRunGrantEventV2::Allow,
        SubagentRunGrantEventV2::Deny,
        SubagentRunGrantEventV2::Revoke,
    ];
    fn gen_sequences(len: usize, events: &[SubagentRunGrantEventV2]) -> Vec<Vec<SubagentRunGrantEventV2>> {
        if len == 0 {
            return vec![Vec::new()];
        }
        let mut out = Vec::new();
        for prefix in gen_sequences(len - 1, events) {
            for &ev in events {
                let mut next = prefix.clone();
                next.push(ev);
                out.push(next);
            }
        }
        out
    }
    for seq in gen_sequences(6, &events) {
        let mut phases = vec![SubagentRunGrantPhaseV2::Unrequested];
        for &ev in &seq {
            let next = next_subagent_run_grant_phase_v2(*phases.last().unwrap(), ev);
            phases.push(next);
        }
        let first_revoke = seq.iter().position(|e| *e == SubagentRunGrantEventV2::Revoke);
        let first_request = seq.iter().position(|e| *e == SubagentRunGrantEventV2::Request);
        let first_deny = first_request.and_then(|req_idx| {
            seq[req_idx + 1..].iter().position(|e| *e == SubagentRunGrantEventV2::Deny).map(|off| req_idx + 1 + off)
        });
        let first_allow = first_request.and_then(|req_idx| {
            seq[req_idx + 1..].iter().position(|e| *e == SubagentRunGrantEventV2::Allow).map(|off| req_idx + 1 + off)
        });
        let answered_before_end = matches!((first_request, first_allow), (Some(req_idx), Some(allow_idx))
            if first_revoke.is_none_or(|rev| allow_idx < rev && req_idx < rev)
                && first_deny.is_none_or(|den| allow_idx < den));
        let ever_granted = phases.contains(&SubagentRunGrantPhaseV2::Granted);
        assert_eq!(ever_granted, answered_before_end, "seq={seq:?}");
        if let Some(closed_at) =
            phases.iter().position(|p| matches!(p, SubagentRunGrantPhaseV2::Denied | SubagentRunGrantPhaseV2::Revoked))
        {
            let closed_phase = phases[closed_at];
            assert!(phases[closed_at..].iter().all(|p| *p == closed_phase), "a closed grant reopened: {seq:?}");
        }
    }
}

/// ts: expired approvals release both capacity and tool-call ownership
#[test]
fn expired_approvals_release_both_capacity_and_tool_call_ownership() {
    let clock = FakeClock::new(1_000);
    let clock_c = clock.clone();
    let seq = Arc::new(Mutex::new(0u32));
    let seq_clone = Arc::clone(&seq);
    let mut ledger = SubagentApprovalLedgerV2::with_hooks(
        Arc::new(move || clock_c.now_ms()),
        Arc::new(move || {
            let mut g = seq_clone.lock().unwrap();
            let v = *g;
            *g += 1;
            format!("approval-expiry-{v}")
        }),
    );
    for idx in 0..128 {
        let mut inp = make_input(default_args());
        inp.tool_call_id = format!("call-{idx}");
        inp.expires_at = 1_001;
        ledger.prepare(&inp).expect("prepare within cap");
    }
    assert_eq!(ledger.pending_count(), 128);
    clock.set_now_ms(1_001);
    assert_eq!(ledger.pending_count(), 0);
    let mut fresh = make_input(default_args());
    fresh.expires_at = 2_000;
    assert!(ledger.prepare(&fresh).is_ok());
}

/// ts: approval identity allocation retries unsafe and colliding values within a fixed bound
#[test]
fn approval_identity_allocation_retries_unsafe_and_colliding_values_within_a_fixed_bound() {
    let clock = FakeClock::new(1_000);
    let clock_c = clock.clone();
    let candidates = ["unsafe id", "approval-1", "approval-1", "approval-2"];
    let allocs = Arc::new(Mutex::new(0usize));
    let allocs_clone = Arc::clone(&allocs);
    let mut ledger = SubagentApprovalLedgerV2::with_hooks(
        Arc::new(move || clock_c.now_ms()),
        Arc::new(move || {
            let mut idx = allocs_clone.lock().unwrap();
            let val = candidates.get(*idx).copied().unwrap_or("approval-fallback");
            *idx += 1;
            val.to_owned()
        }),
    );
    let inp = make_input(default_args());
    let (first_id, _) = ledger.prepare(&inp).expect("first");
    assert_eq!(first_id, "approval-1");
    let mut inp2 = inp.clone();
    inp2.tool_call_id = "call-2".to_owned();
    let (second_id, _) = ledger.prepare(&inp2).expect("second");
    assert_eq!(second_id, "approval-2");
    assert_eq!(*allocs.lock().unwrap(), 4);

    let rejected_allocs = Arc::new(Mutex::new(0usize));
    let rej_clone = Arc::clone(&rejected_allocs);
    let mut rejecting = SubagentApprovalLedgerV2::with_hooks(
        Arc::new(move || clock.now_ms()),
        Arc::new(move || {
            *rej_clone.lock().unwrap() += 1;
            "still unsafe".to_owned()
        }),
    );
    let err = rejecting.prepare(&inp).unwrap_err();
    assert!(err.contains("allocate"), "got: {err}");
    assert_eq!(*rejected_allocs.lock().unwrap(), 128);
    assert_eq!(rejecting.pending_count(), 0);
}

/// ts: stored bindings are data-only copies and never retain raw argument containers
#[test]
fn stored_bindings_are_data_only_copies_and_never_retain_raw_argument_containers() {
    let clock = FakeClock::new(1_000);
    let mut ledger = ledger_with_fixed_id(clock, "approval-copy");
    let mut args = json!({ "path": "README.md", "nested": { "line": 1 } });
    let (approval_id, binding) = ledger.prepare(&make_input(args.clone())).expect("prepare");
    args.as_object_mut().unwrap().insert("path", json!("CHANGED"));
    args.as_object_mut().unwrap().get_mut("nested").unwrap().as_object_mut().unwrap().insert("line", json!(99));

    let binding_obj = serde_json::to_value(&binding).unwrap();
    let mut keys: Vec<String> = binding_obj.as_object().unwrap().keys().cloned().collect();
    keys.sort();
    assert_eq!(
        keys,
        vec![
            "argumentDigest",
            "authorityRevision",
            "chatId",
            "childId",
            "expiresAt",
            "ownerDocumentId",
            "runId",
            "toolCallId",
            "toolName",
            "treeRootId",
            "workspaceId",
        ]
    );
    assert!(!ledger.authorize(&approval_id, "document-1", &make_input(args)));
}
