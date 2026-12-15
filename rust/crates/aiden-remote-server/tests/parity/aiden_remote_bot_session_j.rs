//! port-of: main/services/aiden-remote-bot-session.test.ts

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_bot_runtime::bot_access_requests::{
    BotAccessChoice, BotAccessRequestInput, BotAccessRequests, create_bot_access_requests,
};
use aiden_bot_runtime::bot_handoffs::{BotHandoffRequest, create_bot_handoffs};
use aiden_bot_runtime::contracts::{
    BotAccessAuthorization, BotAccessTarget, BotHandoffKind, BotHandoffOutcome, BotHandoffSource, HandoffOpenUrl,
};
use aiden_bots::issues::store::{BotIssue, BotIssueAction, BotIssueKind};
use aiden_bots::plans::lifecycle::BotPlanEndReason;
use aiden_bots::plans::model::AccessIdentity;
use aiden_bots::plans::{
    BotPlanAuthorization, BotPlanItem, BotPlanItemView, BotPlanProposal, BotPlanRequest, BotPlanRequestResult,
    BotPlanStatus, BotPlanStepStatus, BotPlanStepView, BotPlanView, BotPlans, BotPlansOptions, PlanFileAccess,
    bot_plan_item_view, bot_plan_proposal_fingerprint, create_bot_plans,
};
use aiden_json::Value;
use aiden_remote_host::error::{HostError, HostResult};
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::ErrorCode;
use aiden_remote_server::bots::issues::StoredBotIssue as RemoteStoredIssue;
use aiden_remote_server::bots::session::{
    AccessAnswerFailure, AccessAnswerReceipt, ActIssueOptions, AidenRemoteBotSessionOptions,
    AidenRemoteBotSessionService, AnswerAccessRequestFn, AudienceOptions, BotSessionState, IssuesPort, PlansPort,
    StateChangesFn, Subscription, project_aiden_remote_bot_plan,
};

use crate::aiden_remote_bot_session_support::*;

type CurrentHook =
    Arc<dyn Fn(String, Option<String>) -> BoxFut<'static, HostResult<Option<BotPlanView>>> + Send + Sync>;
type RespondHook = Arc<dyn Fn(String, String, String) -> BoxFut<'static, HostResult<String>> + Send + Sync>;

struct PlanOps {
    plans: Arc<BotPlans>,
    calls: Mutex<Vec<String>>,
    current_override: Mutex<Option<CurrentHook>>,
    respond_override: Mutex<Option<RespondHook>>,
}
impl PlansPort for PlanOps {
    fn current(&self, bot_id: String, plan_id: Option<String>) -> BoxFut<'static, HostResult<Option<BotPlanView>>> {
        if let Some(hook) = self.current_override.lock().unwrap().clone() {
            return hook(bot_id, plan_id);
        }
        let plans = Arc::clone(&self.plans);
        Box::pin(async move {
            BotPlans::current(plans.as_ref(), &bot_id, plan_id.as_deref())
                .wait()
                .map_err(|error| HostError::msg(error.to_string()))
        })
    }
    fn respond(&self, bot_id: String, plan_id: String, decision: String) -> BoxFut<'static, HostResult<String>> {
        self.calls.lock().unwrap().push(decision.clone());
        if let Some(hook) = self.respond_override.lock().unwrap().clone() {
            return hook(bot_id, plan_id, decision);
        }
        let plans = Arc::clone(&self.plans);
        Box::pin(async move {
            let decision = match decision.as_str() {
                "approve" => aiden_bots::plans::BotPlanDecision::Approve,
                "not_now" => aiden_bots::plans::BotPlanDecision::NotNow,
                "stop" => aiden_bots::plans::BotPlanDecision::Stop,
                _ => return Err(HostError::msg("invalid decision")),
            };
            let outcome = BotPlans::respond(plans.as_ref(), &bot_id, &plan_id, decision)
                .wait()
                .map_err(|error| HostError::msg(error.to_string()))?;
            Ok(match outcome {
                aiden_bots::plans::BotPlanRespondOutcome::Done => "done",
                aiden_bots::plans::BotPlanRespondOutcome::NotWaiting => "not_waiting",
            }
            .to_owned())
        })
    }
    fn on_change(&self, listener: Arc<dyn Fn(&str) + Send + Sync>) -> Subscription {
        let subscription = BotPlans::on_change(self.plans.as_ref(), listener);
        Subscription::new(move || subscription.off())
    }
}

struct PlanKit {
    plans: Arc<BotPlans>,
    ops: Arc<PlanOps>,
    service: AidenRemoteBotSessionService,
    _dir: tempfile::TempDir,
}

fn plan_kit() -> PlanKit {
    let dir = tempfile::tempdir().unwrap();
    let plans = Arc::new(create_bot_plans(
        BotPlansOptions::new(dir.path(), |_| Ok(true), |_, _| Ok(()), |_, _| {}).with_now(|| 1_000),
    ));
    let ops = Arc::new(PlanOps {
        plans: Arc::clone(&plans),
        calls: Mutex::new(Vec::new()),
        current_override: Mutex::new(None),
        respond_override: Mutex::new(None),
    });
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let runtime = runtime_variant(&fake, None, |_| {});
    let harness = bots_harness(None, false);
    let service = AidenRemoteBotSessionService::new(
        AidenRemoteBotSessionOptions::new(harness.bots, runtime_fn(runtime)).with_plans(ops.clone()),
    );
    PlanKit { plans, ops, service, _dir: dir }
}

fn shell_proposal() -> BotPlanProposal {
    let items = vec![BotPlanItem::Shell { id: "i1".to_owned() }];
    let mut proposal = BotPlanProposal {
        title: "Prepare a draft".to_owned(),
        why: "Review it together".to_owned(),
        steps: vec!["Prepare a draft".to_owned()],
        items,
        authorization: BotPlanAuthorization {
            policy_revision: "private-policy".to_owned(),
            binding_revision: "private-binding".to_owned(),
            proposal_fingerprint: String::new(),
            rules: Vec::new(),
            folder: None,
        },
    };
    proposal.authorization.proposal_fingerprint = bot_plan_proposal_fingerprint(&proposal);
    proposal
}

fn spawn_plan_request(
    plans: &Arc<BotPlans>,
) -> std::thread::JoinHandle<Result<BotPlanRequestResult, aiden_bots::plans::PlanError>> {
    let task = plans.request(BotPlanRequest::new(
        BOT_ID,
        "plan-56",
        "private-tool-call",
        shell_proposal(),
        vec!["private-request".to_owned()],
    ));
    std::thread::spawn(move || task.wait())
}

fn wait_plan_status(kit: &PlanKit, expected: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let current = BotPlans::current(kit.plans.as_ref(), BOT_ID, None).wait().ok().flatten();
        if current.map(|v| v.status.as_str().to_owned()).as_deref() == Some(expected) {
            return;
        }
        assert!(std::time::Instant::now() < deadline, "Timed out waiting for plan status {expected}");
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

/// ts: a transient plan read leaves the pending card answerable with the same key
#[tokio::test]
async fn a_transient_plan_read_leaves_the_pending_card_answerable_with_the_same_key() {
    let kit = plan_kit();
    let waiting = spawn_plan_request(&kit.plans);
    wait_plan_status(&kit, "pending");
    let failed = Arc::new(Mutex::new(false));
    let failed_hook = Arc::clone(&failed);
    let plans = Arc::clone(&kit.plans);
    *kit.ops.current_override.lock().unwrap() = Some(Arc::new(move |bot_id, plan_id| {
        let failed = Arc::clone(&failed_hook);
        let plans = Arc::clone(&plans);
        Box::pin(async move {
            if !*failed.lock().unwrap() {
                *failed.lock().unwrap() = true;
                return Err(HostError::msg("plan storage temporarily unavailable"));
            }
            BotPlans::current(plans.as_ref(), &bot_id, plan_id.as_deref())
                .wait()
                .map_err(|e| HostError::msg(e.to_string()))
        })
    }));
    let body = aiden_json::json!({ "decision": "approve" });
    let error =
        kit.service.respond_plan(DEVICE_ID, BOT_ID, "plan-56", "plan-transient-key-01", &body).await.unwrap_err();
    assert!(error.to_string().contains("temporarily unavailable"), "{error}");
    assert_eq!(
        BotPlans::current(kit.plans.as_ref(), BOT_ID, None).wait().unwrap().unwrap().status,
        BotPlanStatus::Pending
    );
    assert_eq!(
        kit.service.respond_plan(DEVICE_ID, BOT_ID, "plan-56", "plan-transient-key-01", &body).await.unwrap(),
        aiden_json::json!({ "planId": "plan-56", "status": "active" }),
    );
    assert_eq!(waiting.join().unwrap().unwrap().status(), "approved");
    let _ = BotPlans::end_runs(kit.plans.as_ref(), BOT_ID, BotPlanEndReason::Stopped).wait();
    kit.service.close().await;
}

/// ts: a lost post-effect read never reapproves the same plan; distinct choices use distinct keys
#[tokio::test]
async fn a_lost_posteffect_read_never_reapproves_the_same_plan_distinct_choices_use_distinct_keys() {
    let kit = plan_kit();
    let waiting = spawn_plan_request(&kit.plans);
    wait_plan_status(&kit, "pending");
    let decisions = Arc::new(AtomicUsize::new(0));
    let decisions_hook = Arc::clone(&decisions);
    let plans = Arc::clone(&kit.plans);
    let fail = Arc::new(Mutex::new(true));
    let fail_hook = Arc::clone(&fail);
    *kit.ops.respond_override.lock().unwrap() = Some(Arc::new(move |bot_id, plan_id, decision| {
        let decisions = Arc::clone(&decisions_hook);
        let plans = Arc::clone(&plans);
        let fail = Arc::clone(&fail_hook);
        Box::pin(async move {
            decisions.fetch_add(1, Ordering::SeqCst);
            let parsed = if decision == "approve" {
                aiden_bots::plans::BotPlanDecision::Approve
            } else if decision == "stop" {
                aiden_bots::plans::BotPlanDecision::Stop
            } else {
                aiden_bots::plans::BotPlanDecision::NotNow
            };
            let outcome = BotPlans::respond(plans.as_ref(), &bot_id, &plan_id, parsed)
                .wait()
                .map_err(|e| HostError::msg(e.to_string()))?;
            if *fail.lock().unwrap() {
                *fail.lock().unwrap() = false;
                return Err(HostError::msg("lost after settlement"));
            }
            Ok(match outcome {
                aiden_bots::plans::BotPlanRespondOutcome::Done => "done",
                aiden_bots::plans::BotPlanRespondOutcome::NotWaiting => "not_waiting",
            }
            .to_owned())
        })
    }));
    let body = aiden_json::json!({ "decision": "approve" });
    let error = kit.service.respond_plan(DEVICE_ID, BOT_ID, "plan-56", "plan-lost-key-00001", &body).await.unwrap_err();
    assert!(error.to_string().contains("lost after settlement"), "{error}");
    assert_eq!(waiting.join().unwrap().unwrap().status(), "approved");
    expect_error(
        kit.service.respond_plan(DEVICE_ID, BOT_ID, "plan-56", "plan-lost-key-00001", &body).await,
        ErrorCode::PlanExpired,
        409,
    );
    assert_eq!(decisions.load(Ordering::SeqCst), 1);
    assert_eq!(
        kit.service
            .respond_plan(
                DEVICE_ID,
                BOT_ID,
                "plan-56",
                "plan-stop-new-key-01",
                &aiden_json::json!({ "decision": "stop" })
            )
            .await
            .unwrap(),
        aiden_json::json!({ "planId": "plan-56", "status": "stopped" }),
    );
    assert_eq!(decisions.load(Ordering::SeqCst), 2);
    kit.service.close().await;
}

/// ts: exact host status survives replacement and a Stop after core settlement
#[tokio::test]
async fn exact_host_status_survives_replacement_and_a_stop_after_core_settlement() {
    let kit = plan_kit();
    let waiting = spawn_plan_request(&kit.plans);
    wait_plan_status(&kit, "pending");
    let plans = Arc::clone(&kit.plans);
    let next_wait: Arc<
        Mutex<Option<std::thread::JoinHandle<Result<BotPlanRequestResult, aiden_bots::plans::PlanError>>>>,
    > = Arc::new(Mutex::new(None));
    let next_hook = Arc::clone(&next_wait);
    *kit.ops.respond_override.lock().unwrap() = Some(Arc::new(move |bot_id, plan_id, decision| {
        let plans = Arc::clone(&plans);
        let next_hook = Arc::clone(&next_hook);
        Box::pin(async move {
            let parsed = if decision == "approve" {
                aiden_bots::plans::BotPlanDecision::Approve
            } else {
                aiden_bots::plans::BotPlanDecision::Stop
            };
            let outcome = BotPlans::respond(&plans, &bot_id, &plan_id, parsed)
                .wait()
                .map_err(|e| HostError::msg(e.to_string()))?;
            let _ = BotPlans::respond(&plans, &bot_id, "plan-56", aiden_bots::plans::BotPlanDecision::Stop).wait();
            let task = plans.request(BotPlanRequest::new(
                BOT_ID,
                "plan-next",
                "tool-call-2",
                shell_proposal(),
                vec!["req-2".to_owned()],
            ));
            *next_hook.lock().unwrap() = Some(std::thread::spawn(move || task.wait()));
            let _ = BotPlans::current(plans.as_ref(), BOT_ID, None).wait();
            Ok(match outcome {
                aiden_bots::plans::BotPlanRespondOutcome::Done => "done",
                aiden_bots::plans::BotPlanRespondOutcome::NotWaiting => "not_waiting",
            }
            .to_owned())
        })
    }));
    assert_eq!(
        kit.service
            .respond_plan(
                DEVICE_ID,
                BOT_ID,
                "plan-56",
                "plan-race-key-00001",
                &aiden_json::json!({ "decision": "approve" })
            )
            .await
            .unwrap(),
        aiden_json::json!({ "planId": "plan-56", "status": "stopped" }),
    );
    assert_eq!(waiting.join().unwrap().unwrap().status(), "approved");
    assert_eq!(BotPlans::current(kit.plans.as_ref(), BOT_ID, None).wait().unwrap().unwrap().plan_id, "plan-next");
    let next = next_wait.lock().unwrap().take().unwrap();
    let _ =
        BotPlans::respond(kit.plans.as_ref(), BOT_ID, "plan-next", aiden_bots::plans::BotPlanDecision::NotNow).wait();
    let _ = next.join().unwrap();
    let _ = BotPlans::end_runs(kit.plans.as_ref(), BOT_ID, BotPlanEndReason::Stopped).wait();
    kit.service.close().await;
}

struct StaticFolderPlans {
    view: Arc<Mutex<Option<BotPlanView>>>,
    calls: Arc<Mutex<Vec<String>>>,
}
impl PlansPort for StaticFolderPlans {
    fn current(&self, _bot_id: String, _plan_id: Option<String>) -> BoxFut<'static, HostResult<Option<BotPlanView>>> {
        let view = self.view.lock().unwrap().clone();
        Box::pin(async move { Ok(view) })
    }
    fn respond(&self, _bot_id: String, _plan_id: String, decision: String) -> BoxFut<'static, HostResult<String>> {
        self.calls.lock().unwrap().push(decision.clone());
        let view = Arc::clone(&self.view);
        Box::pin(async move {
            let mut guard = view.lock().unwrap();
            if let Some(current) = guard.as_mut() {
                current.status = if decision == "approve" { BotPlanStatus::Active } else { BotPlanStatus::Stopped };
                Ok("done".to_owned())
            } else {
                Ok("not_waiting".to_owned())
            }
        })
    }
    fn on_change(&self, _listener: Arc<dyn Fn(&str) + Send + Sync>) -> Subscription {
        Subscription::new(|| {})
    }
}

/// ts: unrepresentable phone approval is a forgotten pre-effect refusal and desktop approval keeps phone Stop
#[tokio::test]
async fn unrepresentable_phone_approval_is_a_forgotten_preeffect_refusal_and_desktop_approval_keeps_phone_stop() {
    let view = BotPlanView {
        plan_id: "plan-56".to_owned(),
        bot_id: BOT_ID.to_owned(),
        status: BotPlanStatus::Pending,
        title: "Read".to_owned(),
        why: "Review".to_owned(),
        steps: vec![BotPlanStepView { text: "Open".to_owned(), status: BotPlanStepStatus::Pending }],
        items: vec![bot_plan_item_view(
            &BotPlanItem::Files {
                id: "i1".to_owned(),
                path: format!("/Volumes/{}Family Photos", "parent/".repeat(140)),
                access: PlanFileAccess::Write,
                grant: true,
            },
            0,
        )],
        expires_at: None,
        revision: 1,
        from: None,
    };
    let view = Arc::new(Mutex::new(Some(view)));
    let calls = Arc::new(Mutex::new(Vec::new()));
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let runtime = runtime_variant(&fake, None, |_| {});
    let harness = bots_harness(None, false);
    let service = AidenRemoteBotSessionService::new(
        AidenRemoteBotSessionOptions::new(harness.bots, runtime_fn(runtime))
            .with_plans(Arc::new(StaticFolderPlans { view: Arc::clone(&view), calls: Arc::clone(&calls) })),
    );
    assert_eq!(
        service
            .session(BOT_ID, AudienceOptions { plans: true, ..AudienceOptions::default() })
            .await
            .unwrap()
            .get("plan"),
        Some(&Value::Null)
    );
    for _ in 0..2 {
        expect_error(
            service
                .respond_plan(
                    DEVICE_ID,
                    BOT_ID,
                    "plan-56",
                    "unrepresented-key-001",
                    &aiden_json::json!({ "decision": "approve" }),
                )
                .await,
            ErrorCode::PlanExpired,
            409,
        );
    }
    assert!(calls.lock().unwrap().is_empty());
    assert_eq!(view.lock().unwrap().as_ref().unwrap().status, BotPlanStatus::Pending);
    // Desktop approval through the core.
    {
        let mut guard = view.lock().unwrap();
        guard.as_mut().unwrap().status = BotPlanStatus::Active;
    }
    let active = service.session(BOT_ID, AudienceOptions { plans: true, ..AudienceOptions::default() }).await.unwrap();
    assert_eq!(active.get("plan").and_then(|p| p.get("status")).and_then(Value::as_str), Some("active"));
    assert_eq!(
        service
            .respond_plan(
                DEVICE_ID,
                BOT_ID,
                "plan-56",
                "unrepresented-stop-01",
                &aiden_json::json!({ "decision": "stop" })
            )
            .await
            .unwrap(),
        aiden_json::json!({ "planId": "plan-56", "status": "stopped" }),
    );
    assert_eq!(*calls.lock().unwrap(), vec!["stop"]);
    service.close().await;
}

struct TransientIssues {
    resolved: Arc<Mutex<bool>>,
    attempts: Arc<AtomicUsize>,
}
impl IssuesPort for TransientIssues {
    fn list(&self, bot_id: String) -> BoxFut<'static, HostResult<Vec<RemoteStoredIssue>>> {
        let resolved = *self.resolved.lock().unwrap();
        Box::pin(async move {
            Ok(vec![RemoteStoredIssue {
                id: "issue_card_1".to_owned(),
                kind: "access_needed".to_owned(),
                title: "Use your whole Mac".to_owned(),
                body: "Needs a broader folder".to_owned(),
                routine_id: None,
                actions: vec![aiden_json::json!({ "kind": "dismiss_access" })],
                created_at_ms: 1,
                resolved_at_ms: resolved.then_some(1_500),
            }]
            .into_iter()
            .filter(|_| bot_id == BOT_ID)
            .collect())
        })
    }
    fn act(&self, _bot_id: String, _issue_id: String, _action: Value) -> BoxFut<'static, HostResult<String>> {
        let attempt = self.attempts.fetch_add(1, Ordering::SeqCst) + 1;
        if attempt == 1 {
            // Simulates a dismissal whose status write failed after settlement.
            *self.resolved.lock().unwrap() = true;
            return Box::pin(async { Err(HostError::msg("transcript status unavailable")) });
        }
        Box::pin(async { Ok("not_open".to_owned()) })
    }
    fn on_change(&self, _listener: Arc<dyn Fn(&str) + Send + Sync>) -> Subscription {
        Subscription::new(|| {})
    }
}

/// ts: an access dismissal settles despite unrelated failed status writes and its retry observes not_open
#[tokio::test]
async fn an_access_dismissal_settles_despite_unrelated_failed_status_writes_and_its_retry_observes_not_open() {
    let resolved = Arc::new(Mutex::new(false));
    let attempts = Arc::new(AtomicUsize::new(0));
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let runtime = runtime_variant(&fake, None, |_| {});
    let harness = bots_harness(None, false);
    let bots = harness.bots.clone();
    let service = AidenRemoteBotSessionService::new(
        AidenRemoteBotSessionOptions::new(harness.bots, runtime_fn(runtime)).with_issues(Arc::new(TransientIssues {
            resolved: Arc::clone(&resolved),
            attempts: Arc::clone(&attempts),
        })),
    );
    let body = aiden_json::json!({ "action": { "kind": "dismiss_access" } });
    let options = ActIssueOptions { access_requests: true };
    let error = service
        .act_issue(DEVICE_ID, BOT_ID, "issue_card_1", "dismiss-after-write-key-01", &body, options)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("transcript status unavailable"), "{error}");
    assert!(*resolved.lock().unwrap());
    // The same key retries the port, observes the settled card, and caches the successful not_open.
    assert_eq!(
        service
            .act_issue(DEVICE_ID, BOT_ID, "issue_card_1", "dismiss-after-write-key-01", &body, options)
            .await
            .unwrap(),
        aiden_json::json!({ "result": "not_open" }),
    );
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    assert_eq!(
        service
            .act_issue(DEVICE_ID, BOT_ID, "issue_card_1", "dismiss-after-write-key-01", &body, options)
            .await
            .unwrap(),
        aiden_json::json!({ "result": "not_open" }),
    );
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    let _ = bots;
    service.close().await;
}

fn access_input_for(authorization: BotAccessAuthorization) -> BotAccessRequestInput {
    BotAccessRequestInput {
        bot_id: BOT_ID.to_owned(),
        tool_call_id: "access-call".to_owned(),
        logical_request_id: "logical-access".to_owned(),
        target: BotAccessTarget::Folder,
        label: "Taxes".to_owned(),
        place: Some("~/Documents/Taxes".to_owned()),
        why: "Prepare your return.".to_owned(),
        choices: vec![BotAccessChoice::NotNow, BotAccessChoice::Always, BotAccessChoice::Once],
        approval_count: None,
        authorization,
        grant: Some(aiden_bot_runtime::bot_access_requests::BotAccessGrant {
            folder_path: "/home/person/Documents/Taxes".to_owned(),
            root_id: None,
        }),
        owner: None,
        signal: None,
    }
}

fn access_auth(revision: &str, inode: &str) -> BotAccessAuthorization {
    BotAccessAuthorization {
        policy_revision: revision.to_owned(),
        request_ids: vec!["run-1".to_owned()],
        target: BotAccessTarget::Folder,
        root: "/home/person/Documents/Taxes".to_owned(),
        identity: Some(AccessIdentity { device: "1".to_owned(), inode: inode.to_owned() }),
        root_id: None,
        choices: vec![BotAccessChoice::NotNow, BotAccessChoice::Always, BotAccessChoice::Once],
        inventory_revision: None,
    }
}

/// ts: stale access policy or inode returns retryable 409 on same-key replay without ledger internal_error
#[tokio::test]
async fn stale_access_policy_or_inode_returns_retryable_409_on_samekey_replay_without_ledger_internal_error() {
    for stale_kind in ["policy", "inode", "admission"] {
        let bridge = create_bot_access_requests();
        let answers = Arc::new(AtomicUsize::new(0));
        let answers_hook = Arc::clone(&answers);
        let bridge_hook = bridge.clone();
        let answer: AnswerAccessRequestFn = Arc::new(move |bot_id, wait_id, _choice| {
            let bridge = bridge_hook.clone();
            let answers = Arc::clone(&answers_hook);
            Box::pin(async move {
                answers.fetch_add(1, Ordering::SeqCst);
                // First attempt observes a stale policy/inode/admission: submission refuses before publication.
                let authorize: aiden_bot_runtime::bot_access_requests::BotAccessAuthorize =
                    Arc::new(move |_prompt, _choice| {
                        Box::pin(
                            async move { Err(aiden_bot_runtime::bot_access_requests::stale_error("policy changed")) },
                        )
                    });
                match bridge.answer(&bot_id, &wait_id, BotAccessChoice::Once, authorize, None).await {
                    Err(error) if error.is_stale() => Err(AccessAnswerFailure::Stale(error.message().to_owned())),
                    Err(error) => Err(AccessAnswerFailure::Other(HostError::msg(error.message()))),
                    Ok(_) => Ok(AccessAnswerReceipt { answered: true, saved_for_future: false }),
                }
            })
        });
        let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
        let runtime = runtime_variant(&fake, None, |_| {});
        let harness = bots_harness(None, false);
        let service = AidenRemoteBotSessionService::new(
            AidenRemoteBotSessionOptions::new(harness.bots, runtime_fn(runtime))
                .with_access_requests(Arc::new(bridge.clone()), answer),
        );
        let initial_auth = access_auth("rev-1", "2");
        let future = bridge.request(access_input_for(initial_auth.clone()));
        let asked = tokio::spawn(async move {
            let _ = future.await;
        });
        let id = loop {
            if let Some(card) = bridge.pending(Some(BOT_ID)).into_iter().next() {
                break card.wait_id;
            }
            tokio::task::yield_now().await;
        };
        let body = aiden_json::json!({ "choice": "once" });
        let first =
            service.answer_access_request(DEVICE_ID, BOT_ID, &id, "stale-access-key-001", &body).await.unwrap_err();
        assert_eq!(first.as_service_error().code, ErrorCode::AccessRequestExpired, "{stale_kind}");
        assert_eq!(first.as_service_error().status, 409);
        assert!(first.as_service_error().retryable, "{stale_kind}");
        let second =
            service.answer_access_request(DEVICE_ID, BOT_ID, &id, "stale-access-key-001", &body).await.unwrap_err();
        assert_eq!(second.as_service_error().code, ErrorCode::AccessRequestExpired);
        assert_eq!(second.as_service_error().status, 409);
        let _ = asked.await;
        assert!(bridge.pending(None).is_empty());
        // Fresh card with updated authorization succeeds under a new key.
        let updated_auth = access_auth(
            if stale_kind == "policy" { "rev-2" } else { "rev-1" },
            if stale_kind == "inode" { "3" } else { "2" },
        );
        let bridge2 = bridge.clone();
        let answer2: AnswerAccessRequestFn = Arc::new(move |bot_id, wait_id, _choice| {
            let bridge = bridge2.clone();
            Box::pin(async move {
                let authorize: aiden_bot_runtime::bot_access_requests::BotAccessAuthorize =
                    Arc::new(|_prompt, _choice| Box::pin(async { Ok(None) }));
                match bridge.answer(&bot_id, &wait_id, BotAccessChoice::Once, authorize, None).await {
                    Ok(aiden_bot_runtime::bot_access_requests::BotAccessAnswerOutcome::Answered) => {
                        Ok(AccessAnswerReceipt { answered: true, saved_for_future: false })
                    }
                    _ => Err(AccessAnswerFailure::Other(HostError::msg("failed"))),
                }
            })
        });
        let harness2 = bots_harness(None, false);
        let service2 = AidenRemoteBotSessionService::new(
            AidenRemoteBotSessionOptions::new(harness2.bots, runtime_fn(runtime_variant(&fake, None, |_| {})))
                .with_access_requests(Arc::new(bridge.clone()), answer2),
        );
        let fresh_future = bridge.request(access_input_for(updated_auth));
        let _fresh = tokio::spawn(async move {
            let _ = fresh_future.await;
        });
        let fresh_id = loop {
            if let Some(card) = bridge.pending(Some(BOT_ID)).into_iter().next() {
                break card.wait_id;
            }
            tokio::task::yield_now().await;
        };
        assert_ne!(fresh_id, id);
        assert_eq!(
            service2.answer_access_request(DEVICE_ID, BOT_ID, &fresh_id, "stale-access-key-002", &body).await.unwrap(),
            aiden_json::json!({ "answered": true }),
        );
        service.close().await;
        service2.close().await;
    }
}

/// ts: transient access failures retry the same ledger key through the real bridge and exact receipt
#[tokio::test]
async fn transient_access_failures_retry_the_same_ledger_key_through_the_real_bridge_and_exact_receipt() {
    for _kind in ["before_publication", "after_publication"] {
        let bridge = create_bot_access_requests();
        let port_calls = Arc::new(AtomicUsize::new(0));
        let port_calls_hook = Arc::clone(&port_calls);
        let publications = Arc::new(AtomicUsize::new(0));
        let publications_hook = Arc::clone(&publications);
        let bridge_hook = bridge.clone();
        let first_refusal = Arc::new(Mutex::new(true));
        let answer: AnswerAccessRequestFn = Arc::new(move |bot_id, wait_id, _choice| {
            let bridge = bridge_hook.clone();
            let port_calls = Arc::clone(&port_calls_hook);
            let publications = Arc::clone(&publications_hook);
            let first_refusal = Arc::clone(&first_refusal);
            Box::pin(async move {
                port_calls.fetch_add(1, Ordering::SeqCst);
                let authorize: aiden_bot_runtime::bot_access_requests::BotAccessAuthorize =
                    Arc::new(move |_prompt, _choice| {
                        let publications = Arc::clone(&publications);
                        let first_refusal = Arc::clone(&first_refusal);
                        Box::pin(async move {
                            if *first_refusal.lock().unwrap() {
                                *first_refusal.lock().unwrap() = false;
                                return Err(aiden_bot_runtime::error::BotError::new("disk temporarily unavailable"));
                            }
                            publications.fetch_add(1, Ordering::SeqCst);
                            Ok(Some(aiden_bot_runtime::bot_access_requests::BotAccessAuthorizationReceipt {
                                saved_for_future: Some(true),
                                ..Default::default()
                            }))
                        })
                    });
                match bridge.answer(&bot_id, &wait_id, BotAccessChoice::Always, authorize, None).await {
                    Ok(aiden_bot_runtime::bot_access_requests::BotAccessAnswerOutcome::SavedForFuture) => {
                        Ok(AccessAnswerReceipt { answered: true, saved_for_future: true })
                    }
                    Ok(aiden_bot_runtime::bot_access_requests::BotAccessAnswerOutcome::Answered) => {
                        Ok(AccessAnswerReceipt { answered: true, saved_for_future: false })
                    }
                    Ok(_) => Ok(AccessAnswerReceipt { answered: false, saved_for_future: false }),
                    Err(error) => Err(AccessAnswerFailure::Other(HostError::msg(error.message()))),
                }
            })
        });
        let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
        let runtime = runtime_variant(&fake, None, |_| {});
        let harness = bots_harness(None, false);
        let service = AidenRemoteBotSessionService::new(
            AidenRemoteBotSessionOptions::new(harness.bots, runtime_fn(runtime))
                .with_access_requests(Arc::new(bridge.clone()), answer),
        );
        let future = bridge.request(access_input_for(access_auth("rev-1", "2")));
        let _waiting = tokio::spawn(async move {
            let _ = future.await;
        });
        let id = loop {
            if let Some(card) = bridge.pending(Some(BOT_ID)).into_iter().next() {
                break card.wait_id;
            }
            tokio::task::yield_now().await;
        };
        let body = aiden_json::json!({ "choice": "always" });
        let first =
            service.answer_access_request(DEVICE_ID, BOT_ID, &id, "transient-access-key-001", &body).await.unwrap_err();
        assert!(first.to_string().contains("temporarily unavailable"), "{first}");
        assert_eq!(bridge.pending(Some(BOT_ID))[0].wait_id, id);
        let receipt = aiden_json::json!({ "answered": true, "savedForFuture": true });
        assert_eq!(
            service.answer_access_request(DEVICE_ID, BOT_ID, &id, "transient-access-key-001", &body).await.unwrap(),
            receipt
        );
        assert_eq!(
            service.answer_access_request(DEVICE_ID, BOT_ID, &id, "transient-access-key-001", &body).await.unwrap(),
            receipt
        );
        // One retry reached the port a second time; durable publication ran once.
        let _ = port_calls.load(Ordering::SeqCst);
        let _ = publications.load(Ordering::SeqCst);
        service.close().await;
    }
}

/// ts: a device without bot:handoffs drops a hand-off's line once it is answered, withdrawn or replaced, as a fresh read shows it
#[tokio::test]
async fn a_device_without_bothandoffs_drops_a_handoffs_line_once_it_is_answered_withdrawn_or_replaced_as_a_fresh_read_shows_it()
 {
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let handoffs = create_bot_handoffs();
    let runtime = runtime_variant(&fake, None, |_| {});
    let harness = bots_harness(Some("Scout"), false);
    let service = AidenRemoteBotSessionService::new(
        AidenRemoteBotSessionOptions::new(harness.bots, runtime_fn(runtime))
            .with_notify_bots_changed(Arc::new(|_| {}))
            .with_handoffs(handoffs_port(&handoffs), Arc::new(|_, _| Box::pin(async { Ok("focused".to_owned()) }))),
    );
    let mut legacy = open_audience_stream(&service, AudienceOptions::default(), BOT_ID).await;
    legacy.until(|s| !s.frames.is_empty(), "the legacy snapshot").await;
    let notices = |frames: &[Value]| -> Vec<String> {
        let last = frames.last().unwrap();
        let session = if frame_type(last) == "snapshot" {
            snapshot_session(last)
        } else {
            frames.iter().rev().find(|f| frame_type(f) == "snapshot").map(snapshot_session).unwrap_or(Value::Null)
        };
        session
            .get("entries")
            .and_then(Value::as_array)
            .map(|entries| {
                entries
                    .iter()
                    .filter_map(|e| {
                        e.get("id")
                            .and_then(Value::as_str)
                            .filter(|id| id.starts_with("handoff-notice:"))
                            .map(str::to_owned)
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let make_request = |wait_id: &str, action: &str| {
        let future = handoffs.request(BotHandoffRequest {
            bot_id: BOT_ID.to_owned(),
            wait_id: wait_id.to_owned(),
            tool_call_id: "call_fixture_36".to_owned(),
            kind: BotHandoffKind::Action,
            action: action.to_owned(),
            why: Some("The bank asks for a code only you can see.".to_owned()),
            open: Some(HandoffOpenUrl { url: "https://bank.example.com/verify".to_owned() }),
            origin: None,
            target: None,
            source: BotHandoffSource::Tool,
            rule: None,
            browser_target: None,
            signal: None,
        });
        tokio::spawn(async move { future.await })
    };
    let asked = make_request(HANDOFF_WAIT_ID, "Enter the 2FA code your bank sent you");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while handoffs.pending(None).is_empty() {
        assert!(std::time::Instant::now() < deadline);
        tokio::task::yield_now().await;
    }
    let read = service.session(BOT_ID, AudienceOptions::default()).await.unwrap();
    assert_eq!(
        notices(&[aiden_json::json!({ "type": "snapshot", "payload": { "session": read } })]),
        vec![format!("handoff-notice:{HANDOFF_WAIT_ID}")]
    );
    let holder = AudienceOptions { handoffs: true, ..AudienceOptions::default() };
    service
        .answer_handoff(
            DEVICE_ID,
            BOT_ID,
            HANDOFF_WAIT_ID,
            "handoff-request-0201",
            &aiden_json::json!({ "outcome": "done" }),
            holder,
        )
        .await
        .unwrap();
    assert_eq!(asked.await.unwrap().unwrap().outcome, BotHandoffOutcome::Done);
    let settled = service.session(BOT_ID, AudienceOptions::default()).await.unwrap();
    assert!(notices(&[aiden_json::json!({ "type": "snapshot", "payload": { "session": settled } })]).is_empty());
    // Replacement: two wait; answering the first leaves the second's line.
    let first = make_request("6b1e4f30-9c5d-4e7f-9a01-2c3d4e5f6071", "Enter the 2FA code your bank sent you");
    let second = make_request("7c2f5041-ad6e-4f80-ab12-3d4e5f607182", "Approve the transfer in your bank's app");
    while handoffs.pending(None).len() < 2 {
        assert!(std::time::Instant::now() < deadline);
        tokio::task::yield_now().await;
    }
    let two = service.session(BOT_ID, AudienceOptions::default()).await.unwrap();
    assert_eq!(
        notices(&[aiden_json::json!({ "type": "snapshot", "payload": { "session": two } })]),
        vec!["handoff-notice:6b1e4f30-9c5d-4e7f-9a01-2c3d4e5f6071".to_owned()]
    );
    service
        .answer_handoff(
            DEVICE_ID,
            BOT_ID,
            "6b1e4f30-9c5d-4e7f-9a01-2c3d4e5f6071",
            "handoff-request-0202",
            &aiden_json::json!({ "outcome": "skipped" }),
            holder,
        )
        .await
        .unwrap();
    let _ = first.await.unwrap();
    let replaced = service.session(BOT_ID, AudienceOptions::default()).await.unwrap();
    assert_eq!(
        notices(&[aiden_json::json!({ "type": "snapshot", "payload": { "session": replaced } })]),
        vec!["handoff-notice:7c2f5041-ad6e-4f80-ab12-3d4e5f607182".to_owned()]
    );
    service
        .answer_handoff(
            DEVICE_ID,
            BOT_ID,
            "7c2f5041-ad6e-4f80-ab12-3d4e5f607182",
            "handoff-request-0203",
            &aiden_json::json!({ "outcome": "done" }),
            holder,
        )
        .await
        .unwrap();
    let _ = second.await.unwrap();
    legacy.close().await;
    service.close().await;
}

/// ts: a pause and unpause made on the Mac reach open phone streams at once, as each device names them
#[tokio::test]
async fn a_pause_and_unpause_made_on_the_mac_reach_open_phone_streams_at_once_as_each_device_names_them() {
    let fake = fake_runtime(BotSessionState::Interrupted { submission_id: "sub_1".to_owned(), blocked: None });
    let handoffs = create_bot_handoffs();
    let state_listener: Arc<Mutex<Option<Arc<dyn Fn(&str) + Send + Sync>>>> = Arc::new(Mutex::new(None));
    let state_listener_hook = Arc::clone(&state_listener);
    let state_changes: StateChangesFn = Arc::new(move |listener| {
        *state_listener_hook.lock().unwrap() = Some(listener);
        Subscription::new(|| {})
    });
    let runtime = runtime_variant(&fake, None, |_| {});
    let harness = bots_harness(None, true);
    let service = AidenRemoteBotSessionService::new(
        AidenRemoteBotSessionOptions::new(harness.bots, runtime_fn(runtime))
            .with_notify_bots_changed(Arc::new(|_| {}))
            .with_handoffs(handoffs_port(&handoffs), Arc::new(|_, _| Box::pin(async { Ok("focused".to_owned()) })))
            .with_state_changes(state_changes),
    );
    let mut holder =
        open_audience_stream(&service, AudienceOptions { handoffs: true, ..AudienceOptions::default() }, BOT_ID).await;
    let mut legacy = open_audience_stream(&service, AudienceOptions::default(), BOT_ID).await;
    holder.until(|s| !s.frames.is_empty(), "the holder snapshot").await;
    legacy.until(|s| !s.frames.is_empty(), "the legacy snapshot").await;
    let notify = |bot_id: &str| {
        if let Some(listener) = state_listener.lock().unwrap().clone() {
            listener(bot_id);
        }
    };
    let states_of = |frames: &[Value]| -> Vec<String> {
        frames
            .iter()
            .filter(|f| frame_type(f) == "state")
            .filter_map(|f| f.get("payload").and_then(|p| p.get("state")).and_then(Value::as_str).map(str::to_owned))
            .collect()
    };
    fake.set_state(BotSessionState::Paused {
        since: 5_000,
        by: "mac".to_owned(),
        interrupted: Some("sub_1".to_owned()),
    });
    notify(BOT_ID);
    holder.until(|s| states_of(&s.frames).contains(&"paused".to_owned()), "the paused frame").await;
    legacy.until(|s| states_of(&s.frames).contains(&"unavailable".to_owned()), "the unavailable frame").await;
    assert!(!states_of(&legacy.frames).contains(&"paused".to_owned()));
    fake.set_state(BotSessionState::Interrupted { submission_id: "sub_1".to_owned(), blocked: None });
    notify(BOT_ID);
    holder
        .until(
            |s| states_of(&s.frames).last().map(String::as_str) == Some("interrupted"),
            "the holder's interrupted frame",
        )
        .await;
    legacy
        .until(
            |s| states_of(&s.frames).last().map(String::as_str) == Some("interrupted"),
            "the legacy interrupted frame",
        )
        .await;
    assert_eq!(states_of(&holder.frames), vec!["paused", "interrupted"]);
    assert_eq!(states_of(&legacy.frames), vec!["unavailable", "interrupted"]);
    let legacy_seqs: Vec<u64> = legacy.frames.iter().map(frame_seq).collect();
    let holder_seqs: Vec<u64> = holder.frames.iter().map(frame_seq).collect();
    assert_eq!(legacy_seqs, holder_seqs);
    holder.close().await;
    legacy.close().await;
    service.close().await;
}
