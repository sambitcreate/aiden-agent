//! port-of: main/handlers/bot-allowed.test.ts

use std::sync::Arc;

use aiden_bot_handlers::bot_approvals::{BOT_APPROVE_CHANNEL, register_bot_approval_decision_handler};
use aiden_bot_handlers::ipc::BotHandlerRegistry;
use aiden_bot_runtime::bot_approvals::{
    BotApprovalDecisionSource, BotApprovalOffer, BotApprovalRequest, BotApprovalsOptions, create_bot_approvals,
};
use aiden_json::json;
use pretty_assertions::assert_eq;

/// ts: desktop Always answers retain the offered scope and provenance; unoffered scopes cannot widen a one-time request
#[tokio::test]
async fn desktop_always_answers_retain_offered_scope_and_provenance() {
    let mut registry = BotHandlerRegistry::new();
    let approvals = Arc::new(create_bot_approvals(BotApprovalsOptions::new(|_| Ok(()))));
    register_bot_approval_decision_handler(&mut registry, approvals.clone());

    let mut offered_req = BotApprovalRequest::new(
        "bot:ada",
        "offered",
        "provider-reused",
        "calendar_create",
        "Create event",
        "fingerprint",
    );
    offered_req.always = Some(BotApprovalOffer { key: "private-target-key".to_owned(), count: 3 });
    let offered = approvals.request(offered_req);

    assert_eq!(
        registry
            .invoke_live(BOT_APPROVE_CHANNEL, json!({ "waitId": "offered", "decision": "allow", "scope": "always" }))
            .await
            .unwrap(),
        json!({ "decided": true })
    );
    let decision = offered.await.unwrap();
    assert_eq!(decision.id, "offered");
    assert_eq!(decision.authorization_fingerprint, "fingerprint");
    assert_eq!(decision.answer.as_str(), "allow_always");
    assert_eq!(decision.source, BotApprovalDecisionSource::Person);
    assert_eq!(
        registry
            .invoke_live(BOT_APPROVE_CHANNEL, json!({ "waitId": "offered", "decision": "allow", "scope": "always" }))
            .await
            .unwrap(),
        json!({ "decided": false })
    );

    let ordinary_req = BotApprovalRequest::new(
        "bot:ada",
        "ordinary",
        "provider-reused",
        "calendar_create",
        "Create event",
        "fingerprint",
    );
    let ordinary = approvals.request(ordinary_req);
    registry
        .invoke_live(BOT_APPROVE_CHANNEL, json!({ "waitId": "ordinary", "decision": "allow", "scope": "always" }))
        .await
        .unwrap();
    assert_eq!(
        ordinary.await.unwrap().answer.as_str(),
        "allow",
        "an unoffered scope keeps the ordinary one-time allowance"
    );

    let denied_req = BotApprovalRequest::new(
        "bot:ada",
        "denied",
        "provider-reused",
        "calendar_create",
        "Create event",
        "fingerprint",
    );
    let denied = approvals.request(denied_req);
    let err = registry
        .invoke_live(BOT_APPROVE_CHANNEL, json!({ "waitId": "denied", "decision": "deny", "scope": "always" }))
        .await
        .unwrap_err();
    assert!(err.contains("fields"), "unexpected: {err}");
    assert_eq!(approvals.pending(None).first().map(|p| p.wait_id.as_str()), Some("denied"));
    registry.invoke_live(BOT_APPROVE_CHANNEL, json!({ "waitId": "denied", "decision": "deny" })).await.unwrap();
    assert_eq!(denied.await.unwrap().answer.as_str(), "deny");
}
