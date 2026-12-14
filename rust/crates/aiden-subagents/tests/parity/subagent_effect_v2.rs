//! port-of: main/services/subagents/subagent-effect-v2.test.ts
use aiden_subagents::effect_v2::{
    DurableSubagentApprovalStateV2, DurableSubagentApprovalV2, DurableSubagentEffectKindV2,
    DurableSubagentEffectStateV2, DurableSubagentEffectV2, durable_subagent_effect_records_match_v2,
    parse_durable_subagent_approval_v2, parse_durable_subagent_effect_v2,
    parse_prepare_durable_subagent_effect_v2_input, subagent_effect_evidence_digest_v2,
};
use serde_json::{Value, json};

fn digest_a() -> String {
    "a".repeat(64)
}

fn approval() -> DurableSubagentApprovalV2 {
    DurableSubagentApprovalV2 {
        version: 1,
        approval_id: "approval-1".to_owned(),
        effect_id: "effect-1".to_owned(),
        run_id: "run-1".to_owned(),
        chat_id: "chat-1".to_owned(),
        child_id: "child-1".to_owned(),
        tool_call_id: "call-1".to_owned(),
        tool_name: "tool-1".to_owned(),
        state: DurableSubagentApprovalStateV2::Prepared,
        argument_digest: digest_a(),
        effect_digest: "b".repeat(64),
        authority_digest: "c".repeat(64),
        created_at: 10,
        updated_at: 10,
        expires_at: 100,
    }
}

fn effect() -> DurableSubagentEffectV2 {
    DurableSubagentEffectV2 {
        version: 1,
        effect_id: "effect-1".to_owned(),
        approval_id: "approval-1".to_owned(),
        run_id: "run-1".to_owned(),
        chat_id: "chat-1".to_owned(),
        child_id: "child-1".to_owned(),
        tool_call_id: "call-1".to_owned(),
        tool_name: "tool-1".to_owned(),
        effect_kind: DurableSubagentEffectKindV2::McpMutation,
        state: DurableSubagentEffectStateV2::Prepared,
        argument_digest: digest_a(),
        effect_digest: "b".repeat(64),
        authority_digest: "c".repeat(64),
        prepared_at: 10,
        updated_at: 10,
        terminal_digest: None,
    }
}

/// ts: durable effect records accept exact digest-only evidence
#[test]
fn durable_effect_records_accept_exact_digest_only_evidence() {
    let app = approval();
    let eff = effect();
    assert_eq!(parse_durable_subagent_approval_v2(&serde_json::to_value(&app).unwrap()), Some(app.clone()));
    assert_eq!(parse_durable_subagent_effect_v2(&serde_json::to_value(&eff).unwrap()), Some(eff.clone()));
    assert!(durable_subagent_effect_records_match_v2(&app, &eff));
    let ev = subagent_effect_evidence_digest_v2("startup");
    assert_eq!(ev.len(), 64);
    assert!(ev.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
}

/// ts: durable effect records reject raw or mismatched evidence
#[test]
fn durable_effect_records_reject_raw_or_mismatched_evidence() {
    let mut raw_app = serde_json::to_value(approval()).unwrap();
    raw_app.as_object_mut().unwrap().insert("arguments".into(), json!({ "secret": true }));
    assert!(parse_durable_subagent_approval_v2(&raw_app).is_none());

    let mut raw_eff = serde_json::to_value(effect()).unwrap();
    raw_eff.as_object_mut().unwrap().insert("result".into(), json!("secret"));
    assert!(parse_durable_subagent_effect_v2(&raw_eff).is_none());

    let mut unknown_no_digest = serde_json::to_value(effect()).unwrap();
    unknown_no_digest["state"] = json!("unknown");
    assert!(parse_durable_subagent_effect_v2(&unknown_no_digest).is_none());

    let mut app_auth = approval();
    app_auth.state = DurableSubagentApprovalStateV2::Authorized;
    app_auth.updated_at = 11;
    let mut eff_disp = effect();
    eff_disp.state = DurableSubagentEffectStateV2::DispatchStarted;
    eff_disp.updated_at = 11;
    assert!(!durable_subagent_effect_records_match_v2(&app_auth, &eff_disp));
}

/// ts: effect parsers reject hostile object shapes without invoking accessors or proxy traps
#[test]
fn effect_parsers_reject_hostile_object_shapes_without_invoking_accessors_or_proxy_traps() {
    // Non-object / extra-key shapes are rejected, and parsed records are independent owned copies.
    assert!(parse_durable_subagent_effect_v2(&Value::Array(Vec::new())).is_none());
    let mut extra_app = serde_json::to_value(approval()).unwrap();
    extra_app.as_object_mut().unwrap().insert("hidden".into(), json!("secret"));
    assert!(parse_durable_subagent_approval_v2(&extra_app).is_none());

    let mut prep = json!({
        "approvalId": "approval-1",
        "effectId": "effect-1",
        "runId": "run-1",
        "chatId": "chat-1",
        "childId": "child-1",
        "toolCallId": "call-1",
        "toolName": "tool-1",
        "effectKind": "shell",
        "argumentDigest": digest_a(),
        "effectDigest": "b".repeat(64),
        "authorityDigest": "c".repeat(64),
        "expiresAt": 100
    });
    let parsed = parse_prepare_durable_subagent_effect_v2_input(&prep).expect("valid prep");
    prep["toolName"] = json!("changed-after-parse");
    assert_eq!(parsed.tool_name, "tool-1");
}
