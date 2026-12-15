//! port-of: main/handlers/bot-plans.test.ts

use std::sync::Arc;

use aiden_bot_handlers::bot_plans::{BOT_PLANS_RESPOND_CHANNEL, register_bot_plan_handlers};
use aiden_bot_handlers::ipc::BotHandlerRegistry;
use aiden_bots::plans::{
    BotPlanAuthorization, BotPlanItem, BotPlanProposal, BotPlanRequest, BotPlanRequestResult, BotPlanStatus, BotPlans,
    BotPlansOptions, bot_plan_proposal_fingerprint, create_bot_plans,
};
use aiden_json::json;
use pretty_assertions::assert_eq;
use tempfile::TempDir;

const BOT_ID: &str = "bot:chief";
const PLAN_ID: &str = "plan-1";

struct Fixture {
    _dir: TempDir,
    plans: Arc<BotPlans>,
    registry: BotHandlerRegistry,
    request: tokio::task::JoinHandle<Result<BotPlanRequestResult, aiden_bots::plans::PlanError>>,
}

async fn setup() -> Fixture {
    let dir = TempDir::new().unwrap();
    let plans =
        Arc::new(create_bot_plans(BotPlansOptions::new(dir.path(), |id| Ok(id == BOT_ID), |_, _| Ok(()), |_, _| {})));
    let mut registry = BotHandlerRegistry::new();
    register_bot_plan_handlers(&mut registry, plans.clone());

    let mut proposal = BotPlanProposal {
        title: "Prepare the report".to_owned(),
        why: "Finish the requested task".to_owned(),
        steps: vec!["Write the report".to_owned()],
        items: vec![BotPlanItem::Shell { id: "i1".to_owned() }],
        authorization: BotPlanAuthorization {
            policy_revision: "policy-1".to_owned(),
            binding_revision: "binding-1".to_owned(),
            folder: None,
            rules: vec![],
            proposal_fingerprint: String::new(),
        },
    };
    proposal.authorization.proposal_fingerprint = bot_plan_proposal_fingerprint(&proposal);

    let plans_for_req = plans.clone();
    let request = tokio::task::spawn_blocking(move || {
        plans_for_req
            .request(BotPlanRequest {
                bot_id: BOT_ID.to_owned(),
                plan_id: PLAN_ID.to_owned(),
                tool_call_id: "call-1".to_owned(),
                proposal,
                request_ids: vec!["person-1".to_owned()],
                from: None,
                deadline: None,
                signal: None,
            })
            .wait()
    });
    // Wait until the plan is recorded as pending.
    for _ in 0..50 {
        if plans.current(BOT_ID, None).wait().unwrap().as_ref().map(|p| p.status) == Some(BotPlanStatus::Pending) {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(plans.current(BOT_ID, None).wait().unwrap().as_ref().map(|p| p.status), Some(BotPlanStatus::Pending));
    Fixture { _dir: dir, plans, registry, request }
}

/// ts: plan IPC approves the captured request once and Stop ends only that plan
#[tokio::test]
async fn plan_ipc_approves_captured_request_once_and_stop_ends_only_that_plan() {
    let f = setup().await;
    assert_eq!(
        f.registry
            .invoke_live(
                BOT_PLANS_RESPOND_CHANNEL,
                json!({ "botId": "bot:other", "planId": PLAN_ID, "decision": "approve" })
            )
            .await
            .unwrap(),
        json!({ "result": "not_waiting" })
    );
    assert_eq!(f.plans.current(BOT_ID, None).wait().unwrap().as_ref().map(|p| p.status), Some(BotPlanStatus::Pending));
    assert_eq!(
        f.registry
            .invoke_live(
                BOT_PLANS_RESPOND_CHANNEL,
                json!({ "botId": BOT_ID, "planId": PLAN_ID, "decision": "approve" })
            )
            .await
            .unwrap(),
        json!({ "result": "done" })
    );
    assert_eq!(f.request.await.unwrap().unwrap().status(), "approved");
    assert_eq!(f.plans.current(BOT_ID, None).wait().unwrap().as_ref().map(|p| p.status), Some(BotPlanStatus::Active));
    assert_eq!(
        f.registry
            .invoke_live(
                BOT_PLANS_RESPOND_CHANNEL,
                json!({ "botId": BOT_ID, "planId": PLAN_ID, "decision": "approve" })
            )
            .await
            .unwrap(),
        json!({ "result": "not_waiting" })
    );
    assert_eq!(
        f.registry
            .invoke_live(
                BOT_PLANS_RESPOND_CHANNEL,
                json!({ "botId": BOT_ID, "planId": "another-plan", "decision": "stop" })
            )
            .await
            .unwrap(),
        json!({ "result": "not_waiting" })
    );
    assert_eq!(f.plans.current(BOT_ID, None).wait().unwrap().as_ref().map(|p| p.status), Some(BotPlanStatus::Active));
    assert_eq!(
        f.registry
            .invoke_live(BOT_PLANS_RESPOND_CHANNEL, json!({ "botId": BOT_ID, "planId": PLAN_ID, "decision": "stop" }))
            .await
            .unwrap(),
        json!({ "result": "done" })
    );
    assert_eq!(f.plans.current(BOT_ID, None).wait().unwrap().as_ref().map(|p| p.status), Some(BotPlanStatus::Stopped));
    f.plans.forget_bot(BOT_ID).wait().unwrap();
}

/// ts: Not now settles a waiting plan without creating active coverage
#[tokio::test]
async fn not_now_settles_waiting_plan_without_active_coverage() {
    let f = setup().await;
    assert_eq!(
        f.registry
            .invoke_live(
                BOT_PLANS_RESPOND_CHANNEL,
                json!({ "botId": BOT_ID, "planId": PLAN_ID, "decision": "not_now" })
            )
            .await
            .unwrap(),
        json!({ "result": "done" })
    );
    assert_eq!(f.request.await.unwrap().unwrap(), BotPlanRequestResult::Declined);
    assert_eq!(f.plans.current(BOT_ID, None).wait().unwrap(), None);
    assert_eq!(
        f.registry
            .invoke_live(
                BOT_PLANS_RESPOND_CHANNEL,
                json!({ "botId": BOT_ID, "planId": PLAN_ID, "decision": "approve" })
            )
            .await
            .unwrap(),
        json!({ "result": "not_waiting" })
    );
    f.plans.forget_bot(BOT_ID).wait().unwrap();
}

/// ts: plan IPC refuses malformed answers before affecting the waiting request
#[tokio::test]
async fn plan_ipc_refuses_malformed_answers_before_affecting_waiting_request() {
    let f = setup().await;
    let invalid_inputs = vec![
        json!(null),
        json!([]),
        json!({ "botId": BOT_ID, "planId": PLAN_ID, "decision": "allow" }),
        json!({ "botId": BOT_ID, "planId": "../other", "decision": "approve" }),
        json!({ "botId": "../other", "planId": PLAN_ID, "decision": "approve" }),
        json!({ "botId": BOT_ID, "planId": PLAN_ID, "decision": "approve", "proposal": { "title": "Different work" } }),
        json!({ "botId": BOT_ID, "planId": PLAN_ID, "decision": "approve", "authorization": { "policyRevision": "new" } }),
    ];
    for input in invalid_inputs {
        let err = f.registry.invoke_live(BOT_PLANS_RESPOND_CHANNEL, input).await.unwrap_err();
        assert!(err.contains("Invalid plan response"), "unexpected: {err}");
        assert_eq!(
            f.plans.current(BOT_ID, None).wait().unwrap().as_ref().map(|p| p.status),
            Some(BotPlanStatus::Pending)
        );
    }
    assert_eq!(
        f.registry
            .invoke_live(
                BOT_PLANS_RESPOND_CHANNEL,
                json!({ "botId": BOT_ID, "planId": PLAN_ID, "decision": "not_now" })
            )
            .await
            .unwrap(),
        json!({ "result": "done" })
    );
    f.request.await.unwrap().unwrap();
    f.plans.forget_bot(BOT_ID).wait().unwrap();
}
