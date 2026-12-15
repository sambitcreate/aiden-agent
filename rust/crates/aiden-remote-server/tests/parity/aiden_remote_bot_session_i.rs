//! port-of: main/services/aiden-remote-bot-session.test.ts

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use aiden_bots::plans::lifecycle::BotPlanEndReason as LifecycleEndReason;
use aiden_bots::plans::model::bot_plan_item_view;
use aiden_bots::plans::{
    BotPlanAuthorization, BotPlanItem, BotPlanProposal, BotPlanRequest, BotPlanRequestResult, BotPlanStatus,
    BotPlanStepStatus, BotPlanStepView, BotPlanView, BotPlans, BotPlansOptions, PlanError, PlanFileAccess,
    bot_plan_proposal_fingerprint, create_bot_plans,
};
use aiden_json::Value;
use aiden_remote_host::error::{HostError, HostResult};
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::ErrorCode;
use aiden_remote_server::bots::session::{
    AidenRemoteBotSessionOptions, AidenRemoteBotSessionService, AudienceOptions, BotSessionState, BotTurnIntents,
    PlansPort, Subscription, project_aiden_remote_bot_plan,
};
use serde_json::json as sjson;
use tempfile::TempDir;

use crate::aiden_remote_bot_session_support::*;

type ValidatorFn = Arc<dyn Fn(&str, &BotPlanProposal) -> Result<(), PlanError> + Send + Sync>;

struct PlanHost {
    plans: Arc<BotPlans>,
    service: AidenRemoteBotSessionService,
    _dir: TempDir,
    validators: Arc<Mutex<ValidatorFn>>,
}

fn shell_proposal(items: Vec<BotPlanItem>) -> BotPlanProposal {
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

fn plan_host(items: Vec<BotPlanItem>) -> PlanHost {
    let dir = tempfile::tempdir().expect("tempdir");
    let validators: Arc<Mutex<ValidatorFn>> = Arc::new(Mutex::new(Arc::new(|_, _| Ok(()))));
    let validator_hook = Arc::clone(&validators);
    let plans = Arc::new(create_bot_plans(
        BotPlansOptions::new(
            dir.path(),
            |_bot| Ok(true),
            move |bot, proposal| (validator_hook.lock().unwrap())(bot, proposal),
            |_bot, _plan_id| {},
        )
        .with_now(|| 1_000),
    ));
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let runtime = runtime_variant(&fake, None, |_| {});
    let harness = bots_harness(None, false);
    let service = AidenRemoteBotSessionService::new(
        AidenRemoteBotSessionOptions::new(harness.bots, runtime_fn(runtime))
            .with_plans(Arc::new(plans.clone()) as Arc<dyn PlansPort>),
    );
    PlanHost { plans, service, _dir: dir, validators }
}

fn spawn_plan_request(
    plans: &Arc<BotPlans>,
    plan_id: &str,
    proposal: BotPlanProposal,
) -> std::thread::JoinHandle<Result<BotPlanRequestResult, PlanError>> {
    let plans = Arc::clone(plans);
    let plan_id = plan_id.to_owned();
    let mut request =
        BotPlanRequest::new(BOT_ID, plan_id, "private-tool-call", proposal, vec!["private-request".to_owned()]);
    request.from = None;
    let task = plans.request(request);
    std::thread::spawn(move || task.wait())
}

fn wait_plan_status(host: &PlanHost, expected: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let current = BotPlans::current(host.plans.as_ref(), BOT_ID, None).wait().ok().flatten();
        if current.map(|view| view.status.as_str().to_owned()).as_deref() == Some(expected) {
            return;
        }
        assert!(std::time::Instant::now() < deadline, "Timed out waiting for plan status {expected}");
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

impl Drop for PlanHost {
    fn drop(&mut self) {
        let _ = self.plans.end_runs(BOT_ID, LifecycleEndReason::Stopped).wait();
    }
}

fn plans_holder() -> AudienceOptions {
    AudienceOptions { plans: true, ..AudienceOptions::default() }
}

/// ts: plan is omitted unless bot:plans is negotiated; pending snapshots, events and reconnect stay public
#[tokio::test]
async fn plan_is_omitted_unless_botplans_is_negotiated_pending_snapshots_events_and_reconnect_stay_public() {
    let host = plan_host(vec![BotPlanItem::Shell { id: "i1".to_owned() }]);
    let mut holder = open_audience_stream(&host.service, plans_holder(), BOT_ID).await;
    let mut legacy = open_audience_stream(&host.service, AudienceOptions::default(), BOT_ID).await;
    holder.until(|s| s.frames.len() == 1, "holder attached").await;
    legacy.until(|s| s.frames.len() == 1, "legacy attached").await;
    let waiting =
        spawn_plan_request(&host.plans, "plan-56", shell_proposal(vec![BotPlanItem::Shell { id: "i1".to_owned() }]));
    wait_plan_status(&host, "pending");
    let snapshot = host.service.session(BOT_ID, plans_holder()).await.unwrap();
    assert_eq!(snapshot.get("plan").and_then(|p| p.get("status")).and_then(Value::as_str), Some("pending"));
    let legacy_snapshot = host.service.session(BOT_ID, AudienceOptions::default()).await.unwrap();
    assert!(legacy_snapshot.get("plan").is_none());
    holder.until(|s| s.frames.iter().any(|f| frame_type(f) == "plan"), "pending plan frame").await;
    let wire = aiden_json::to_string(snapshot.get("plan").unwrap());
    for private in ["private-", "authorization", "toolCallId", "requestIds", "revision", "shell-1", BOT_ID] {
        assert!(!wire.contains(private), "{private} leaked: {wire}");
    }
    assert!(
        !legacy
            .frames
            .iter()
            .any(|f| frame_type(f) == "plan"
                || (frame_type(f) == "snapshot" && snapshot_session(f).get("plan").is_some()))
    );
    host.service
        .respond_plan(
            DEVICE_ID,
            BOT_ID,
            "plan-56",
            "plan-approve-key-0001",
            &aiden_json::json!({ "decision": "approve" }),
        )
        .await
        .unwrap();
    let result = waiting.join().unwrap().unwrap();
    assert_eq!(result.status(), "approved");
    let active = host.service.session(BOT_ID, plans_holder()).await.unwrap();
    assert_eq!(active.get("plan").and_then(|p| p.get("status")).and_then(Value::as_str), Some("active"));
    assert!(active.get("plan").and_then(|p| p.get("expiresAt")).is_some());
    holder.close().await;
    legacy.close().await;
    host.service.close().await;
}

/// ts: respond approve reaches core once per key; settled refusals are forgotten and unknown decisions are 400
#[tokio::test]
async fn respond_approve_reaches_core_once_per_key_settled_refusals_are_forgotten_and_unknown_decisions_are_400() {
    let host = plan_host(vec![BotPlanItem::Shell { id: "i1".to_owned() }]);
    expect_error(
        host.service
            .respond_plan(
                DEVICE_ID,
                BOT_ID,
                "plan-56",
                "plan-retry-key-0001",
                &aiden_json::json!({ "decision": "approve" }),
            )
            .await,
        ErrorCode::PlanExpired,
        409,
    );
    let waiting =
        spawn_plan_request(&host.plans, "plan-56", shell_proposal(vec![BotPlanItem::Shell { id: "i1".to_owned() }]));
    wait_plan_status(&host, "pending");
    expect_error(
        host.service
            .respond_plan(
                DEVICE_ID,
                BOT_ID,
                "plan-56",
                "plan-bad-key-000001",
                &aiden_json::json!({ "decision": "allow" }),
            )
            .await,
        ErrorCode::InvalidRequest,
        400,
    );
    let body = aiden_json::json!({ "decision": "approve" });
    let (first, second) = tokio::join!(
        host.service.respond_plan(DEVICE_ID, BOT_ID, "plan-56", "plan-retry-key-0001", &body),
        host.service.respond_plan(DEVICE_ID, BOT_ID, "plan-56", "plan-retry-key-0001", &body),
    );
    assert_eq!(first.unwrap(), aiden_json::json!({ "planId": "plan-56", "status": "active" }));
    assert_eq!(second.unwrap(), aiden_json::json!({ "planId": "plan-56", "status": "active" }));
    assert_eq!(waiting.join().unwrap().unwrap().status(), "approved");
    assert_eq!(
        host.service.respond_plan(DEVICE_ID, BOT_ID, "plan-56", "plan-retry-key-0001", &body).await.unwrap(),
        aiden_json::json!({ "planId": "plan-56", "status": "active" }),
    );
    expect_error(
        host.service
            .respond_plan(
                DEVICE_ID,
                BOT_ID,
                "plan-56",
                "plan-retry-key-0001",
                &aiden_json::json!({ "decision": "stop" }),
            )
            .await,
        ErrorCode::IdempotencyConflict,
        409,
    );
    expect_error(
        host.service.respond_plan(DEVICE_ID, BOT_ID, "plan-56", "plan-other-key-0001", &body).await,
        ErrorCode::PlanExpired,
        409,
    );
    let stopped = host
        .service
        .respond_plan(DEVICE_ID, BOT_ID, "plan-56", "plan-stop-key-00001", &aiden_json::json!({ "decision": "stop" }))
        .await
        .unwrap();
    assert_eq!(stopped, aiden_json::json!({ "planId": "plan-56", "status": "stopped" }));
    host.service.close().await;
}

/// ts: approval revalidation failure grants nothing and does not poison a later exact same-key attempt
#[tokio::test]
async fn approval_revalidation_failure_grants_nothing_and_does_not_poison_a_later_exact_samekey_attempt() {
    let host = plan_host(vec![BotPlanItem::Shell { id: "i1".to_owned() }]);
    *host.validators.lock().unwrap() = Arc::new(|_, _| Err(PlanError::new("binding changed")));
    let rejected_wait =
        spawn_plan_request(&host.plans, "plan-56", shell_proposal(vec![BotPlanItem::Shell { id: "i1".to_owned() }]));
    let body = aiden_json::json!({ "decision": "approve" });
    let error =
        host.service.respond_plan(DEVICE_ID, BOT_ID, "plan-56", "plan-policy-key-001", &body).await.unwrap_err();
    assert!(error.to_string().contains("binding changed"), "{error}");
    let rejected = rejected_wait.join().unwrap();
    assert!(rejected.is_err());
    assert!(BotPlans::current(host.plans.as_ref(), BOT_ID, None).wait().unwrap().is_none());
    expect_error(
        host.service.respond_plan(DEVICE_ID, BOT_ID, "plan-56", "plan-policy-key-001", &body).await,
        ErrorCode::PlanExpired,
        409,
    );
    *host.validators.lock().unwrap() = Arc::new(|_, _| Ok(()));
    let retry_wait =
        spawn_plan_request(&host.plans, "plan-56", shell_proposal(vec![BotPlanItem::Shell { id: "i1".to_owned() }]));
    wait_plan_status(&host, "pending");
    assert_eq!(
        host.service.respond_plan(DEVICE_ID, BOT_ID, "plan-56", "plan-policy-key-001", &body).await.unwrap(),
        aiden_json::json!({ "planId": "plan-56", "status": "active" }),
    );
    assert_eq!(retry_wait.join().unwrap().unwrap().status(), "approved");
    host.service.close().await;
}

/// ts: Not now clears the core wait and reconnect reflects ended and missing plans
#[tokio::test]
async fn not_now_clears_the_core_wait_and_reconnect_reflects_ended_and_missing_plans() {
    let host = plan_host(vec![BotPlanItem::Shell { id: "i1".to_owned() }]);
    let waiting =
        spawn_plan_request(&host.plans, "plan-56", shell_proposal(vec![BotPlanItem::Shell { id: "i1".to_owned() }]));
    wait_plan_status(&host, "pending");
    let body = aiden_json::json!({ "decision": "not_now" });
    let answer = || host.service.respond_plan(DEVICE_ID, BOT_ID, "plan-56", "plan-decline-key-01", &body);
    assert_eq!(answer().await.unwrap(), aiden_json::json!({ "planId": "plan-56", "status": "stopped" }));
    assert_eq!(waiting.join().unwrap().unwrap().status(), "declined");
    assert_eq!(answer().await.unwrap(), aiden_json::json!({ "planId": "plan-56", "status": "stopped" }));
    let mut reconnect = open_audience_stream(&host.service, plans_holder(), BOT_ID).await;
    reconnect.until(|s| s.frames.len() == 1, "reconnect snapshot").await;
    assert_eq!(snapshot_session(&reconnect.frames[0]).get("plan"), Some(&Value::Null));
    reconnect.close().await;
    host.service.close().await;
}

/// ts: opposing plan decisions with independent keys settle exactly once
#[tokio::test]
async fn opposing_plan_decisions_with_independent_keys_settle_exactly_once() {
    let host = plan_host(vec![BotPlanItem::Shell { id: "i1".to_owned() }]);
    let waiting =
        spawn_plan_request(&host.plans, "plan-56", shell_proposal(vec![BotPlanItem::Shell { id: "i1".to_owned() }]));
    wait_plan_status(&host, "pending");
    let approve_body = aiden_json::json!({ "decision": "approve" });
    let decline_body = aiden_json::json!({ "decision": "not_now" });
    let approve = host.service.respond_plan(DEVICE_ID, BOT_ID, "plan-56", "plan-race-approve-01", &approve_body);
    let decline = host.service.respond_plan("other-phone", BOT_ID, "plan-56", "plan-race-not-now-01", &decline_body);
    let (a, b) = tokio::join!(approve, decline);
    let successes = [&a, &b].iter().filter(|r| r.is_ok()).count();
    assert_eq!(successes, 1);
    let loser = if a.is_err() { &a } else { &b };
    assert_eq!(loser.as_ref().unwrap_err().as_service_error().code, ErrorCode::PlanExpired);
    let result = waiting.join().unwrap().unwrap();
    let current = BotPlans::current(host.plans.as_ref(), BOT_ID, None).wait().unwrap();
    assert_eq!(current.is_some_and(|p| p.status == BotPlanStatus::Active), result.status() == "approved");
    let success = if let Ok(value) = a { value } else { b.unwrap() };
    assert_eq!(
        success.get("status").and_then(Value::as_str),
        Some(if result.status() == "approved" { "active" } else { "stopped" })
    );
    host.service.close().await;
}

/// ts: host lifecycle changes reach reconnect; a host without plans never advertises or emits them
#[tokio::test]
async fn host_lifecycle_changes_reach_reconnect_a_host_without_plans_never_advertises_or_emits_them() {
    let host = plan_host(vec![BotPlanItem::Shell { id: "i1".to_owned() }]);
    let waiting =
        spawn_plan_request(&host.plans, "plan-56", shell_proposal(vec![BotPlanItem::Shell { id: "i1".to_owned() }]));
    wait_plan_status(&host, "pending");
    assert!(host.service.supports_plans());
    host.service
        .respond_plan(
            DEVICE_ID,
            BOT_ID,
            "plan-56",
            "plan-lifecycle-key-1",
            &aiden_json::json!({ "decision": "approve" }),
        )
        .await
        .unwrap();
    let _ = waiting.join().unwrap().unwrap();
    host.plans.end_runs(BOT_ID, LifecycleEndReason::Finished).wait().unwrap();
    let mut reconnect = open_audience_stream(&host.service, plans_holder(), BOT_ID).await;
    reconnect.until(|s| s.frames.len() == 1, "ended reconnect").await;
    assert_eq!(
        snapshot_session(&reconnect.frames[0]).get("plan").and_then(|p| p.get("status")).and_then(Value::as_str),
        Some("finished")
    );
    reconnect.close().await;
    host.plans.forget_bot(BOT_ID).wait().unwrap();
    let session = host.service.session(BOT_ID, plans_holder()).await.unwrap();
    assert_eq!(session.get("plan"), Some(&Value::Null));
    host.service.close().await;

    let fake = fake_runtime(BotSessionState::Idle);
    let bare = session_service(fake);
    assert!(!bare.supports_plans());
    let session = bare.session(BOT_ID, plans_holder()).await.unwrap();
    assert!(session.get("plan").is_none());
    expect_error(
        bare.respond_plan(
            DEVICE_ID,
            BOT_ID,
            "plan-56",
            "plan-no-host-key-001",
            &aiden_json::json!({ "decision": "approve" }),
        )
        .await,
        ErrorCode::NotFound,
        404,
    );
    bare.close().await;
}

struct StaticPlans {
    view: Arc<Mutex<Option<BotPlanView>>>,
    changed: Arc<Mutex<Option<Arc<dyn Fn(&str) + Send + Sync>>>>,
}
impl PlansPort for StaticPlans {
    fn current(&self, _bot_id: String, _plan_id: Option<String>) -> BoxFut<'static, HostResult<Option<BotPlanView>>> {
        let view = self.view.lock().unwrap().clone();
        Box::pin(async move { Ok(view) })
    }
    fn respond(&self, _bot_id: String, _plan_id: String, _decision: String) -> BoxFut<'static, HostResult<String>> {
        Box::pin(async { Ok("not_waiting".to_owned()) })
    }
    fn on_change(&self, listener: Arc<dyn Fn(&str) + Send + Sync>) -> Subscription {
        *self.changed.lock().unwrap() = Some(listener);
        Subscription::new(|| {})
    }
}

fn running_activity_service(
    driven: TestConversation,
    fake: &Arc<TestRuntime>,
    plans: Arc<dyn PlansPort>,
) -> AidenRemoteBotSessionService {
    let runtime = runtime_variant(fake, Some(driven), |_| {});
    let harness = bots_harness(None, true);
    AidenRemoteBotSessionService::new(
        AidenRemoteBotSessionOptions::new(harness.bots, runtime_fn(runtime))
            .with_presets(empty_presets())
            .with_notify_bots_changed(Arc::new(|_| {}))
            .with_turn_intents(BotTurnIntents::new())
            .with_plans(plans),
    )
}

fn last_seq(frames: &[Value]) -> u64 {
    frames.last().map(frame_seq).unwrap_or(0)
}

fn maximal_plan(plan_id: &str) -> BotPlanView {
    let items: Vec<BotPlanItem> = (0..8)
        .map(|n| BotPlanItem::Rule {
            id: format!("i{n}"),
            rule_id: format!("r{n}"),
            rule_fingerprint: format!("f{n}"),
            label: format!("{} (up to 25)", "界".repeat(120)),
            max: 25,
        })
        .collect();
    let _ = items;
    BotPlanView {
        plan_id: plan_id.to_owned(),
        bot_id: BOT_ID.to_owned(),
        status: BotPlanStatus::Pending,
        title: "界".repeat(80),
        why: "界".repeat(300),
        from: Some("界".repeat(120)),
        steps: (0..10)
            .map(|_| BotPlanStepView { text: "界".repeat(200), status: BotPlanStepStatus::Pending })
            .collect(),
        items: (0..8)
            .map(|n| aiden_bots::plans::model::BotPlanItemView {
                id: format!("i{n}"),
                line: "界".repeat(120),
                details: (0..6).map(|_| "界".repeat(160)).collect(),
                used: Some(25),
                max: Some(25),
                file_scope: None,
            })
            .collect(),
        expires_at: None,
        revision: 1,
    }
}

/// ts: maximum plan members are budgeted before partial, queued messages and transcript
#[tokio::test]
async fn maximum_plan_members_are_budgeted_before_partial_queued_messages_and_transcript() {
    let driven = TestConversation::new(
        vec![user(1, "Plan dinners")],
        docs(&[("pi.live", sjson!({ "run": { "inputs": [1] } }))]),
    );
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let view = Arc::new(Mutex::new(Some(maximal_plan("plan-budget"))));
    let changed: Arc<Mutex<Option<Arc<dyn Fn(&str) + Send + Sync>>>> = Arc::new(Mutex::new(None));
    let plans = Arc::new(StaticPlans { view: Arc::clone(&view), changed: Arc::clone(&changed) });
    let service = running_activity_service(driven.clone(), &fake, plans);
    let holder_options = AudienceOptions { activity: true, plans: true, ..AudienceOptions::default() };
    let legacy_options = AudienceOptions { activity: true, ..AudienceOptions::default() };
    let mut holder = open_audience_stream(&service, holder_options.clone(), BOT_ID).await;
    let mut legacy = open_audience_stream(&service, legacy_options.clone(), BOT_ID).await;
    holder.until(|s| s.frames.len() == 1, "holder snapshot").await;
    legacy.until(|s| s.frames.len() == 1, "legacy snapshot").await;
    let phase = |frame: &Value| {
        snapshot_session(frame).get("activity").and_then(|a| a.get("phase")).and_then(Value::as_str).map(str::to_owned)
    };
    assert_eq!(phase(&holder.frames[0]).as_deref(), Some("waiting"));
    assert_eq!(phase(&legacy.frames[0]).as_deref(), Some("waiting"));
    let escaped = "\u{0001}";
    let texts: Vec<String> = (0..3).map(|n| format!("m{n} {}", escaped.repeat(32_000 - 3))).collect();
    let mut view_docs = HashMap::from([(
        "pi.inbox".to_owned(),
        sjson!({ "items": texts.iter().enumerate().map(|(i,t)| sjson!({ "id": 30 + i as u64, "mode": "followUp", "content": [{ "type": "text", "text": t }] })).collect::<Vec<_>>() }),
    )]);
    view_docs.insert(
        "pi.live".to_owned(),
        sjson!({ "generation": { "message": { "content": [{ "type": "text", "text": escaped.repeat(100_000) }] } } }),
    );
    driven.emit_view(vec![user(1, "Plan dinners"), assistant(2, &escaped.repeat(100_000))], view_docs).await;
    let snapshot = service.session(BOT_ID, holder_options).await.unwrap();
    let current_view = view.lock().unwrap().clone().unwrap();
    let expected_plan = project_aiden_remote_bot_plan(&current_view);
    assert_eq!(snapshot.get("plan"), expected_plan.as_ref());
    assert_eq!(snapshot.get("hasOlder"), Some(&Value::from(true)));
    assert!(aiden_json::to_string(&snapshot).len() < aiden_remote_server::bots::session::MAX_SSE_FRAME_BYTES);
    *view.lock().unwrap() = None;
    if let Some(listener) = changed.lock().unwrap().clone() {
        listener(BOT_ID);
    }
    holder
        .until(
            |s| {
                s.frames.iter().any(|f| {
                    frame_type(f) == "plan" && f.get("payload").and_then(|p| p.get("plan")).is_some_and(Value::is_null)
                })
            },
            "plan cleared",
        )
        .await;
    legacy.until(|s| last_seq(&s.frames) == last_seq(&holder.frames), "legacy caught up").await;
    assert!(!legacy.frames.iter().any(|f| frame_type(f) == "plan"));
    assert!(gapless(&holder.frames));
    assert!(gapless(&legacy.frames));
    holder.close().await;
    legacy.close().await;
    service.close().await;
}

/// ts: hidden pending folder scope preserves waiting activity and gapless legacy streams
#[tokio::test]
async fn hidden_pending_folder_scope_preserves_waiting_activity_and_gapless_legacy_streams() {
    let initial_plan = BotPlanView {
        plan_id: "folder-plan".to_owned(),
        bot_id: BOT_ID.to_owned(),
        status: BotPlanStatus::Pending,
        title: "Read".to_owned(),
        why: "Review".to_owned(),
        steps: vec![BotPlanStepView { text: "Open".to_owned(), status: BotPlanStepStatus::Pending }],
        items: vec![bot_plan_item_view(
            &BotPlanItem::Files {
                id: "files".to_owned(),
                path: format!("/Volumes/{}Family Photos", "parent/".repeat(140)),
                access: PlanFileAccess::Read,
                grant: true,
            },
            0,
        )],
        expires_at: None,
        revision: 1,
        from: None,
    };
    let driven = TestConversation::new(
        vec![user(1, "Review the folder")],
        docs(&[("pi.live", sjson!({ "run": { "inputs": [1] } }))]),
    );
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let view = Arc::new(Mutex::new(Some(initial_plan)));
    let changed: Arc<Mutex<Option<Arc<dyn Fn(&str) + Send + Sync>>>> = Arc::new(Mutex::new(None));
    let plans = Arc::new(StaticPlans { view: Arc::clone(&view), changed: Arc::clone(&changed) });
    let service = running_activity_service(driven, &fake, plans);
    let holder_options = AudienceOptions { activity: true, plans: true, ..AudienceOptions::default() };
    let legacy_options = AudienceOptions { activity: true, ..AudienceOptions::default() };
    let mut holder = open_audience_stream(&service, holder_options, BOT_ID).await;
    let mut legacy = open_audience_stream(&service, legacy_options, BOT_ID).await;
    holder.until(|s| s.frames.len() == 1, "holder snapshot").await;
    legacy.until(|s| s.frames.len() == 1, "legacy snapshot").await;
    assert_eq!(snapshot_session(&holder.frames[0]).get("plan"), Some(&Value::Null));
    assert_eq!(
        snapshot_session(&holder.frames[0]).get("activity").and_then(|a| a.get("phase")).and_then(Value::as_str),
        Some("waiting")
    );
    assert_eq!(
        snapshot_session(&legacy.frames[0]).get("activity").and_then(|a| a.get("phase")).and_then(Value::as_str),
        Some("waiting")
    );
    assert!(snapshot_session(&legacy.frames[0]).get("plan").is_none());
    *view.lock().unwrap() = Some(BotPlanView {
        plan_id: "folder-plan".to_owned(),
        bot_id: BOT_ID.to_owned(),
        status: BotPlanStatus::Pending,
        title: "Read".to_owned(),
        why: "Review".to_owned(),
        steps: vec![BotPlanStepView { text: "Open".to_owned(), status: BotPlanStepStatus::Pending }],
        items: vec![bot_plan_item_view(
            &BotPlanItem::Files {
                id: "files".to_owned(),
                path: "/Volumes/Family Photos".to_owned(),
                access: PlanFileAccess::Read,
                grant: true,
            },
            0,
        )],
        expires_at: None,
        revision: 1,
        from: None,
    });
    if let Some(listener) = changed.lock().unwrap().clone() {
        listener(BOT_ID);
    }
    holder
        .until(
            |s| {
                s.frames.iter().any(|f| {
                    frame_type(f) == "plan"
                        && f.get("payload").and_then(|p| p.get("plan")).is_some_and(|p| !p.is_null())
                })
            },
            "representable card",
        )
        .await;
    legacy.until(|s| last_seq(&s.frames) == last_seq(&holder.frames), "legacy no-op").await;
    *view.lock().unwrap() = None;
    if let Some(listener) = changed.lock().unwrap().clone() {
        listener(BOT_ID);
    }
    holder
        .until(
            |s| {
                s.frames.iter().any(|f| {
                    frame_type(f) == "plan" && f.get("payload").and_then(|p| p.get("plan")).is_some_and(Value::is_null)
                })
            },
            "clear card",
        )
        .await;
    legacy.until(|s| last_seq(&s.frames) == last_seq(&holder.frames), "legacy clear caught up").await;
    assert!(gapless(&holder.frames));
    assert!(gapless(&legacy.frames));
    assert!(!legacy.frames.iter().any(|f| frame_type(f) == "plan"));
    holder.close().await;
    legacy.close().await;
    service.close().await;
}
