//! port-of: main/services/subagents/subagent-mcp-mutation-approval.test.ts

use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_json::json;
use aiden_subagent_tools::mcp::mutation_approval::{
    PrepareSubagentMcpMutationApprovalV2Input, SubagentMcpMutationApprovalCoreV2,
    subagent_mcp_mutation_binding_digest_v2,
};
use aiden_subagents::approval_v2::SubagentApprovalLedgerV2;
use aiden_subagents::authority_v2::{
    SubagentMcpDestructiveProfileV2, SubagentMcpIdempotencyProfileV2, SubagentMcpMutationClassificationV2,
    SubagentMcpMutationEffectProfileV2, SubagentMcpOpenWorldProfileV2, SubagentMcpTaskSupportV2,
    subagent_mcp_effect_profile_fingerprint_v2,
};

fn sample_profile() -> SubagentMcpMutationEffectProfileV2 {
    let fp = subagent_mcp_effect_profile_fingerprint_v2(
        SubagentMcpMutationClassificationV2::DeclaredMutating,
        SubagentMcpDestructiveProfileV2::Additive,
        SubagentMcpIdempotencyProfileV2::NotDeclared,
        SubagentMcpOpenWorldProfileV2::Closed,
        SubagentMcpTaskSupportV2::Forbidden,
    );
    SubagentMcpMutationEffectProfileV2 {
        classification: SubagentMcpMutationClassificationV2::DeclaredMutating,
        destructive: SubagentMcpDestructiveProfileV2::Additive,
        idempotency: SubagentMcpIdempotencyProfileV2::NotDeclared,
        open_world: SubagentMcpOpenWorldProfileV2::Closed,
        task_support: SubagentMcpTaskSupportV2::Forbidden,
        fingerprint: fp,
    }
}

fn sample_input() -> PrepareSubagentMcpMutationApprovalV2Input {
    PrepareSubagentMcpMutationApprovalV2Input {
        tree_root_id: "root-1".to_owned(),
        run_id: "run-1".to_owned(),
        child_id: "child-1".to_owned(),
        child_label: "Worker".to_owned(),
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        owner_document_id: "doc-1".to_owned(),
        tool_call_id: "call-1".to_owned(),
        agent_tool_name: "mcp_srv_create".to_owned(),
        authority_revision: 1,
        server_id: "srv".to_owned(),
        connection_fingerprint: "a".repeat(64),
        tool_name: "create".to_owned(),
        schema_hash: "b".repeat(64),
        effect_profile: sample_profile(),
        arguments: json!({ "b": 2, "a": "hello\u{202e}world" }),
        timeout_ms: 30_000,
        expires_at: 100_000,
        prior_unknown_effect: false,
    }
}

fn ledger_with_clock(clock: Arc<AtomicI64>) -> Arc<Mutex<SubagentApprovalLedgerV2>> {
    let seq = Arc::new(AtomicUsize::new(1));
    Arc::new(Mutex::new(SubagentApprovalLedgerV2::with_hooks(
        Arc::new(move || clock.load(Ordering::SeqCst)),
        Arc::new(move || format!("appr-{}", seq.fetch_add(1, Ordering::SeqCst))),
    )))
}

/// ts: mutation approval snapshots exact canonical arguments and complete safe display
#[test]
fn mutation_approval_snapshots_exact_canonical_arguments_and_complete_safe_display() {
    let clock = Arc::new(AtomicI64::new(10_000));
    let core = SubagentMcpMutationApprovalCoreV2::new(Arc::new(|t| Ok(t.to_owned())), ledger_with_clock(clock));
    let prep = core.prepare(&sample_input()).unwrap();
    assert_eq!(prep.details.kind, "subagent-mcp-mutation");
    assert_eq!(prep.details.connection_digest_prefix, "a".repeat(12));
    assert_eq!(prep.details.schema_digest_prefix, "b".repeat(12));
    assert!(!prep.details.automatic_retry);
    assert!(!prep.details.rollback_available);
    // Keys sorted canonical, bidi control escaped.
    assert!(prep.details.canonical_arguments.starts_with("{\"a\":\"hello\\u{202e}world\",\"b\":2}"));
}

/// ts: mutation binding digest covers profile, exact arguments, and prior unknown state
#[test]
fn mutation_binding_digest_covers_profile_exact_arguments_and_prior_unknown_state() {
    let d0 = subagent_mcp_mutation_binding_digest_v2(
        "srv",
        &"a".repeat(64),
        "create",
        &"b".repeat(64),
        &"c".repeat(64),
        "{\"x\":1}",
        false,
    );
    assert_ne!(
        d0,
        subagent_mcp_mutation_binding_digest_v2(
            "srv",
            &"a".repeat(64),
            "create",
            &"b".repeat(64),
            &"d".repeat(64),
            "{\"x\":1}",
            false
        )
    );
    assert_ne!(
        d0,
        subagent_mcp_mutation_binding_digest_v2(
            "srv",
            &"a".repeat(64),
            "create",
            &"b".repeat(64),
            &"c".repeat(64),
            "{\"x\":2}",
            false
        )
    );
    assert_ne!(
        d0,
        subagent_mcp_mutation_binding_digest_v2(
            "srv",
            &"a".repeat(64),
            "create",
            &"b".repeat(64),
            &"c".repeat(64),
            "{\"x\":1}",
            true
        )
    );
}

/// ts: mutation approval is owner-bound, expiring, and consumed once
#[test]
fn mutation_approval_is_owner_bound_expiring_and_consumed_once() {
    let clock = Arc::new(AtomicI64::new(10_000));
    let core =
        SubagentMcpMutationApprovalCoreV2::new(Arc::new(|t| Ok(t.to_owned())), ledger_with_clock(Arc::clone(&clock)));
    let input = sample_input();
    let prep = core.prepare(&input).unwrap();

    // Wrong owner cannot authorize.
    assert!(!core.authorize(&prep.approval_id, "other-doc", &input));
    // Correct owner authorizes.
    assert!(core.authorize(&prep.approval_id, "doc-1", &input));
    // Consume succeeds once.
    assert!(core.consume(&prep.approval_id, &input));
    // Replay fails.
    assert!(!core.consume(&prep.approval_id, &input));

    // Expiry blocks consume.
    let mut input2 = sample_input();
    input2.tool_call_id = "call-2".to_owned();
    let prep2 = core.prepare(&input2).unwrap();
    assert!(core.authorize(&prep2.approval_id, "doc-1", &input2));
    clock.store(200_000, Ordering::SeqCst);
    assert!(!core.consume(&prep2.approval_id, &input2));
}

/// ts: prior unknown copy is explicit and credential-redaction changes deny preparation
#[test]
fn prior_unknown_copy_is_explicit_and_credential_redaction_changes_deny_preparation() {
    let clock = Arc::new(AtomicI64::new(10_000));
    let core = SubagentMcpMutationApprovalCoreV2::new(
        Arc::new(|t| Ok(t.replace("secret-tok", "[REDACTED]"))),
        ledger_with_clock(clock),
    );
    let mut prior = sample_input();
    prior.prior_unknown_effect = true;
    let prep = core.prepare(&prior).unwrap();
    assert!(prep.details.prior_unknown_effect);

    let mut leaky = sample_input();
    leaky.tool_call_id = "call-leak".to_owned();
    leaky.arguments = json!({ "token": "secret-tok" });
    let err = core.prepare(&leaky).unwrap_err();
    assert!(err.contains("credential material"), "got {err}");
}
