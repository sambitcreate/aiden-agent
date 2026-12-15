//! port-of: main/services/aiden-remote-bot-session.test.ts

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_bot_runtime::bot_access_requests::{
    BotAccessGrant, BotAccessRequestInput, BotAccessRequestPrompt, BotAccessRequests, create_bot_access_requests,
};
use aiden_bot_runtime::bot_approvals::{
    BotApprovalOffer, BotApprovalRequest, BotApprovalsOptions, create_bot_approvals,
};
use aiden_bot_runtime::contracts::{BotAccessAuthorization, BotAccessChoice, BotAccessTarget};
use aiden_bots::issues::store::{
    BotAccessAuthorization as IssueAccessAuthorization, BotAccessIdentity as IssueAccessIdentity, BotIssue,
    BotIssueAccess, BotIssueAction, BotIssueKind, BotIssueResolution,
};
use aiden_bots::plans::model::AccessIdentity;
use aiden_remote_host::error::{HostError, HostResult};
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::ErrorCode;
use aiden_remote_server::bots::issues::StoredBotIssue as RemoteStoredIssue;
use aiden_remote_server::bots::session::{
    AccessAnswerFailure, AccessAnswerReceipt, AccessCountOptions, ActIssueOptions, AidenRemoteBotSessionOptions,
    AidenRemoteBotSessionService, AnswerAccessRequestFn, AudienceOptions, BotSessionState, IssuesPort, Subscription,
};
use serde_json::json as sjson;

use crate::aiden_remote_bot_session_support::*;

fn access_authorization() -> BotAccessAuthorization {
    BotAccessAuthorization {
        policy_revision: "rev-1".to_owned(),
        request_ids: vec!["run-1".to_owned()],
        target: BotAccessTarget::Folder,
        root: "/home/person/Documents/Taxes".to_owned(),
        identity: Some(AccessIdentity { device: "1".to_owned(), inode: "2".to_owned() }),
        root_id: None,
        choices: vec![BotAccessChoice::NotNow, BotAccessChoice::Always, BotAccessChoice::Once],
        inventory_revision: None,
    }
}

fn access_input() -> BotAccessRequestInput {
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
        authorization: access_authorization(),
        grant: Some(BotAccessGrant { folder_path: "/home/person/Documents/Taxes".to_owned(), root_id: None }),
        owner: None,
        signal: None,
    }
}

fn whole_mac_input() -> BotAccessRequestInput {
    let mut input = access_input();
    input.logical_request_id = "whole".to_owned();
    input.target = BotAccessTarget::WholeMac;
    input.label = "your whole Mac".to_owned();
    input.place = None;
    input.choices = vec![BotAccessChoice::NotNow, BotAccessChoice::Once];
    input.grant = None;
    input.authorization = BotAccessAuthorization {
        policy_revision: "rev-1".to_owned(),
        request_ids: vec!["run-1".to_owned()],
        target: BotAccessTarget::WholeMac,
        root: "/".to_owned(),
        identity: None,
        root_id: None,
        choices: vec![BotAccessChoice::NotNow, BotAccessChoice::Once],
        inventory_revision: None,
    };
    input
}

fn simple_answer(bridge: &BotAccessRequests, authorizations: Arc<AtomicUsize>) -> AnswerAccessRequestFn {
    let bridge = bridge.clone();
    Arc::new(move |bot_id, wait_id, choice| {
        let bridge = bridge.clone();
        let authorizations = Arc::clone(&authorizations);
        Box::pin(async move {
            let choice = match choice.as_str() {
                "once" => BotAccessChoice::Once,
                "always" => BotAccessChoice::Always,
                _ => BotAccessChoice::NotNow,
            };
            let authorize: aiden_bot_runtime::bot_access_requests::BotAccessAuthorize =
                Arc::new(move |_prompt, _choice| {
                    let authorizations = Arc::clone(&authorizations);
                    Box::pin(async move {
                        authorizations.fetch_add(1, Ordering::SeqCst);
                        Ok(None)
                    })
                });
            match bridge.answer(&bot_id, &wait_id, choice, authorize, None).await {
                Ok(aiden_bot_runtime::bot_access_requests::BotAccessAnswerOutcome::Answered) => {
                    Ok(AccessAnswerReceipt { answered: true, saved_for_future: false })
                }
                Ok(_) => Ok(AccessAnswerReceipt { answered: false, saved_for_future: false }),
                Err(error) => Err(AccessAnswerFailure::Other(HostError::msg(error.message()))),
            }
        })
    })
}

struct AccessKit {
    bridge: BotAccessRequests,
    service: AidenRemoteBotSessionService,
    authorizations: Arc<AtomicUsize>,
}

fn access_kit(issues: Option<Arc<dyn IssuesPort>>) -> AccessKit {
    let bridge = create_bot_access_requests();
    let authorizations = Arc::new(AtomicUsize::new(0));
    let answer = simple_answer(&bridge, Arc::clone(&authorizations));
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let runtime = runtime_variant(&fake, None, |_| {});
    let harness = bots_harness(None, false);
    let mut options = AidenRemoteBotSessionOptions::new(harness.bots, runtime_fn(runtime))
        .with_access_requests(Arc::new(bridge.clone()), answer);
    if let Some(issues) = issues {
        options = options.with_issues(issues);
    }
    AccessKit { bridge, service: AidenRemoteBotSessionService::new(options), authorizations }
}

fn spawn_access(bridge: &BotAccessRequests, input: BotAccessRequestInput) {
    let future = bridge.request(input);
    tokio::spawn(async move {
        let _ = future.await;
    });
}

fn access_holder() -> AudienceOptions {
    AudienceOptions { access_requests: true, ..AudienceOptions::default() }
}

async fn wait_access_pending(bridge: &BotAccessRequests) -> String {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if let Some(card) = bridge.pending(Some(BOT_ID)).into_iter().next() {
            return card.wait_id;
        }
        assert!(std::time::Instant::now() < deadline, "Timed out waiting for the access card");
        tokio::task::yield_now().await;
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    }
}

/// ts: access requests reach holders, while legacy phones and paired desktops fold notice removal to a fresh snapshot
#[tokio::test]
async fn access_requests_reach_holders_while_legacy_phones_and_paired_desktops_fold_notice_removal_to_a_fresh_snapshot()
{
    let kit = access_kit(None);
    let mut holder = open_audience_stream(&kit.service, access_holder(), BOT_ID).await;
    let mut legacy = open_audience_stream(&kit.service, AudienceOptions::default(), BOT_ID).await;
    holder.until(|s| s.frames.len() == 1, "holder snapshot").await;
    legacy.until(|s| s.frames.len() == 1, "legacy snapshot").await;
    spawn_access(&kit.bridge, access_input());
    let wait_id = wait_access_pending(&kit.bridge).await;
    holder.until(|s| s.frames.iter().any(|f| frame_type(f) == "access_request"), "access frame").await;
    legacy.until(|s| s.frames.iter().any(|f| frame_type(f) == "entry"), "legacy access notice").await;
    let holder_session = kit.service.session(BOT_ID, access_holder()).await.unwrap();
    assert_eq!(
        holder_session.get("accessRequest").and_then(|a| a.get("waitId")).and_then(aiden_json::Value::as_str),
        Some(wait_id.as_str())
    );
    for raw in &holder.raw {
        assert!(!raw.contains("authorization") && !raw.contains("folderPath"));
    }
    let read = kit.service.session(BOT_ID, AudienceOptions::default()).await.unwrap();
    assert!(read.get("accessRequest").is_none());
    let last_entry = read.get("entries").and_then(aiden_json::Value::as_array).unwrap().last().unwrap();
    assert_eq!(
        last_entry,
        &aiden_json::json!({ "type": "message", "role": "assistant", "id": format!("access-notice:{wait_id}"), "text": "Planner needs you on your computer: allow access to Taxes" }),
    );
    let receipt = kit
        .service
        .answer_access_request(
            DEVICE_ID,
            BOT_ID,
            &wait_id,
            "access-answer-key-001",
            &aiden_json::json!({ "choice": "once" }),
        )
        .await
        .unwrap();
    assert_eq!(receipt, aiden_json::json!({ "answered": true }));
    legacy.until(|s| s.frames.last().is_some_and(|f| frame_type(f) == "snapshot"), "notice removed by snapshot").await;
    holder
        .until(
            |s| {
                s.frames
                    .last()
                    .and_then(|f| f.get("payload"))
                    .and_then(|p| p.get("accessRequest"))
                    .map(|v| v.is_null())
                    .unwrap_or(false)
            },
            "holder card removed",
        )
        .await;
    let after = kit.service.session(BOT_ID, AudienceOptions::default()).await.unwrap();
    assert!(
        !after.get("entries").and_then(aiden_json::Value::as_array).unwrap().iter().any(|e| e
            .get("id")
            .and_then(aiden_json::Value::as_str)
            .is_some_and(|id| id.starts_with("access-notice:")))
    );
    assert!(gapless(&holder.frames));
    assert!(gapless(&legacy.frames));
    holder.close().await;
    legacy.close().await;
    kit.service.close().await;
}

/// ts: access answer replay survives a lost response and never authorizes twice; unoffered and settled choices are refused
#[tokio::test]
async fn access_answer_replay_survives_a_lost_response_and_never_authorizes_twice_unoffered_and_settled_choices_are_refused()
 {
    let kit = access_kit(None);
    spawn_access(&kit.bridge, access_input());
    let wait_id = wait_access_pending(&kit.bridge).await;
    let body = aiden_json::json!({ "choice": "always" });
    kit.service.answer_access_request(DEVICE_ID, BOT_ID, &wait_id, "access-answer-key-002", &body).await.unwrap();
    assert_eq!(
        kit.service.answer_access_request(DEVICE_ID, BOT_ID, &wait_id, "access-answer-key-002", &body).await.unwrap(),
        aiden_json::json!({ "answered": true }),
    );
    assert_eq!(kit.authorizations.load(Ordering::SeqCst), 1);
    expect_error(
        kit.service
            .answer_access_request(
                DEVICE_ID,
                BOT_ID,
                &wait_id,
                "access-answer-key-003",
                &aiden_json::json!({ "choice": "once" }),
            )
            .await,
        ErrorCode::AccessRequestExpired,
        409,
    );
    expect_error(
        kit.service
            .answer_access_request(
                DEVICE_ID,
                BOT_ID,
                &wait_id,
                "access-answer-key-002",
                &aiden_json::json!({ "choice": "not_now" }),
            )
            .await,
        ErrorCode::IdempotencyConflict,
        409,
    );
    spawn_access(&kit.bridge, whole_mac_input());
    let whole_id = wait_access_pending(&kit.bridge).await;
    expect_error(
        kit.service
            .answer_access_request(
                DEVICE_ID,
                BOT_ID,
                &whole_id,
                "access-answer-key-004",
                &aiden_json::json!({ "choice": "always" }),
            )
            .await,
        ErrorCode::InvalidRequest,
        400,
    );
    assert_eq!(kit.bridge.pending(Some(BOT_ID)).len(), 1);
    kit.service
        .answer_access_request(
            DEVICE_ID,
            BOT_ID,
            &whole_id,
            "access-answer-key-004",
            &aiden_json::json!({ "choice": "not_now" }),
        )
        .await
        .unwrap();
    kit.service.close().await;
}

struct AccessIssueHost {
    cards: Arc<Mutex<Vec<BotIssue>>>,
    calls: Arc<Mutex<Vec<(String, String, String)>>>,
    listeners: Arc<Mutex<Vec<Arc<dyn Fn(&str) + Send + Sync>>>>,
    act_behavior: Mutex<Vec<HostResult<String>>>,
}
impl AccessIssueHost {
    fn new(cards: Vec<BotIssue>) -> Arc<Self> {
        Arc::new(Self {
            cards: Arc::new(Mutex::new(cards)),
            calls: Arc::new(Mutex::new(Vec::new())),
            listeners: Arc::new(Mutex::new(Vec::new())),
            act_behavior: Mutex::new(Vec::new()),
        })
    }
    fn queue_act(&self, results: Vec<HostResult<String>>) {
        *self.act_behavior.lock().unwrap() = results;
    }
    fn settle(&self, issue_id: &str) {
        for card in self.cards.lock().unwrap().iter_mut() {
            if card.id == issue_id {
                card.actions.clear();
                card.resolved_at = Some(1_792_564_800_000);
                card.resolution = Some(BotIssueResolution::Fixed);
            }
        }
        for listener in self.listeners.lock().unwrap().clone() {
            listener(BOT_ID);
        }
    }
}
impl IssuesPort for AccessIssueHost {
    fn list(&self, bot_id: String) -> BoxFut<'static, HostResult<Vec<RemoteStoredIssue>>> {
        let cards = self.cards.lock().unwrap().clone();
        Box::pin(async move {
            Ok(cards
                .into_iter()
                .filter(|c| c.bot_id == bot_id)
                .map(|issue| RemoteStoredIssue {
                    id: issue.id,
                    kind: serde_json::to_value(issue.kind).unwrap().as_str().unwrap().to_owned(),
                    title: issue.title,
                    body: issue.body,
                    routine_id: issue.routine_id,
                    actions: issue.actions.iter().map(|a| aj(&serde_json::to_value(a).unwrap())).collect(),
                    created_at_ms: issue.created_at,
                    resolved_at_ms: issue.resolved_at,
                })
                .collect())
        })
    }
    fn act(&self, bot_id: String, issue_id: String, action: aiden_json::Value) -> BoxFut<'static, HostResult<String>> {
        self.calls.lock().unwrap().push((bot_id, issue_id, aiden_json::to_string(&action)));
        let behavior = {
            let mut queue = self.act_behavior.lock().unwrap();
            if queue.len() > 1 {
                queue.remove(0)
            } else if queue.is_empty() {
                Ok("done".to_owned())
            } else {
                queue[0].clone()
            }
        };
        Box::pin(async move { behavior })
    }
    fn on_change(&self, listener: Arc<dyn Fn(&str) + Send + Sync>) -> Subscription {
        self.listeners.lock().unwrap().push(listener);
        Subscription::new(|| {})
    }
}

fn issue_card_h() -> BotIssue {
    BotIssue {
        id: "issue_card_1".to_owned(),
        bot_id: BOT_ID.to_owned(),
        kind: BotIssueKind::RunStalled,
        dedupe_key: "run:stalled:1".to_owned(),
        title: "A reply has been quiet for 10 minutes".to_owned(),
        body: "The Bot is still working on the invoices.".to_owned(),
        routine_id: None,
        access: None,
        actions: vec![BotIssueAction::StopRun, BotIssueAction::KeepWaiting],
        created_at: aiden_remote_proto::time::parse_rfc3339("2026-10-27T09:06:00.000Z", "ts").unwrap(),
        resolved_at: None,
        resolution: None,
    }
}

fn access_issue_authorization() -> IssueAccessAuthorization {
    IssueAccessAuthorization {
        policy_revision: "rev-1".to_owned(),
        request_ids: vec!["run-1".to_owned()],
        target: "folder".to_owned(),
        root: "/home/person/Documents/Taxes".to_owned(),
        identity: Some(IssueAccessIdentity { device: "1".to_owned(), inode: "2".to_owned() }),
        root_id: None,
        choices: vec!["not_now".to_owned(), "always".to_owned(), "once".to_owned()],
        inventory_revision: None,
    }
}

/// ts: access issues and allow_folder reach holders only, including settled issue events
#[tokio::test]
async fn access_issues_and_allow_folder_reach_holders_only_including_settled_issue_events() {
    let mut access = issue_card_h();
    access.id = "issue_access_holder".to_owned();
    access.kind = BotIssueKind::AccessNeeded;
    access.actions = vec![BotIssueAction::AllowFolder];
    access.access = Some(BotIssueAccess {
        label: "Taxes".to_owned(),
        folder_path: Some("/private/Taxes".to_owned()),
        root_id: None,
        authorization: access_issue_authorization(),
    });
    let host = AccessIssueHost::new(vec![access, issue_card_h()]);
    let kit = access_kit(Some(host.clone()));
    let holder_options = AudienceOptions { issues: true, access_requests: true, ..AudienceOptions::default() };
    let old_options = AudienceOptions { issues: true, ..AudienceOptions::default() };
    let mut holder = open_audience_stream(&kit.service, holder_options.clone(), BOT_ID).await;
    let mut old = open_audience_stream(&kit.service, old_options.clone(), BOT_ID).await;
    holder.until(|s| s.frames.len() == 1, "holder issues").await;
    old.until(|s| s.frames.len() == 1, "legacy issues").await;
    let kinds: Vec<String> = kit
        .service
        .session(BOT_ID, holder_options)
        .await
        .unwrap()
        .get("issues")
        .and_then(aiden_json::Value::as_array)
        .unwrap()
        .iter()
        .filter_map(|i| i.get("kind").and_then(aiden_json::Value::as_str).map(str::to_owned))
        .collect();
    assert_eq!(kinds, vec!["run_stalled", "access_needed"]);
    for raw in &holder.raw {
        assert!(!raw.contains("/private/Taxes"));
    }
    for raw in &old.raw {
        assert!(!raw.contains("access_needed"));
    }
    let body = aiden_json::json!({ "action": { "kind": "allow_folder" } });
    let denied = kit
        .service
        .act_issue(
            DEVICE_ID,
            BOT_ID,
            "issue_access_holder",
            "access-issue-key-001",
            &body,
            ActIssueOptions { access_requests: false },
        )
        .await
        .unwrap_err();
    assert_eq!(denied.as_service_error().code, ErrorCode::CapabilityDenied);
    assert_eq!(
        kit.service
            .act_issue(
                DEVICE_ID,
                BOT_ID,
                "issue_access_holder",
                "access-issue-key-001",
                &body,
                ActIssueOptions { access_requests: true }
            )
            .await
            .unwrap(),
        aiden_json::json!({ "result": "done" }),
    );
    host.settle("issue_access_holder");
    holder.until(|s| s.frames.iter().any(|f| frame_type(f) == "issues"), "settled access issue").await;
    old.until(|s| s.frames.iter().any(|f| frame_type(f) == "issues"), "legacy issues advance").await;
    for raw in &old.raw {
        assert!(!raw.contains("access_needed") && !raw.contains("allow_folder"));
    }
    holder.close().await;
    old.close().await;
    kit.service.close().await;
}

/// ts: public open issue counts exclude hidden access requests for nonholders
#[tokio::test]
async fn public_open_issue_counts_exclude_hidden_access_requests_for_nonholders() {
    let mut access = issue_card_h();
    access.id = "issue_access_count".to_owned();
    access.kind = BotIssueKind::AccessNeeded;
    let mut settled = issue_card_h();
    settled.id = "issue_settled_count".to_owned();
    settled.resolved_at = Some(123);
    let host = AccessIssueHost::new(vec![issue_card_h(), access, settled]);
    let kit = access_kit(Some(host));
    assert_eq!(kit.service.open_issue_count(BOT_ID, AccessCountOptions { access_requests: false }).await.unwrap(), 1);
    assert_eq!(kit.service.open_issue_count(BOT_ID, AccessCountOptions { access_requests: true }).await.unwrap(), 2);
    kit.service.close().await;
}

/// ts: saved access receipt replays after card disappears without executing authority twice
#[tokio::test]
async fn saved_access_receipt_replays_after_card_disappears_without_executing_authority_twice() {
    let bridge = create_bot_access_requests();
    let effects = Arc::new(AtomicUsize::new(0));
    let effects_hook = Arc::clone(&effects);
    let bridge_hook = bridge.clone();
    let answer: AnswerAccessRequestFn = Arc::new(move |bot_id, wait_id, choice| {
        let bridge = bridge_hook.clone();
        let effects = Arc::clone(&effects_hook);
        Box::pin(async move {
            let choice = if choice == "always" {
                BotAccessChoice::Always
            } else if choice == "once" {
                BotAccessChoice::Once
            } else {
                BotAccessChoice::NotNow
            };
            let authorize: aiden_bot_runtime::bot_access_requests::BotAccessAuthorize =
                Arc::new(move |_prompt, _choice| {
                    let effects = Arc::clone(&effects);
                    Box::pin(async move {
                        effects.fetch_add(1, Ordering::SeqCst);
                        Ok(Some(aiden_bot_runtime::bot_access_requests::BotAccessAuthorizationReceipt {
                            saved_for_future: Some(true),
                            ..Default::default()
                        }))
                    })
                });
            match bridge.answer(&bot_id, &wait_id, choice, authorize, None).await {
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
    spawn_access(&bridge, access_input());
    let id = wait_access_pending(&bridge).await;
    let receipt = aiden_json::json!({ "answered": true, "savedForFuture": true });
    let body = aiden_json::json!({ "choice": "always" });
    assert_eq!(
        service.answer_access_request(DEVICE_ID, BOT_ID, &id, "saved-access-key-001", &body).await.unwrap(),
        receipt
    );
    assert_eq!(
        service.answer_access_request(DEVICE_ID, BOT_ID, &id, "saved-access-key-001", &body).await.unwrap(),
        receipt
    );
    assert_eq!(
        service.answer_access_request(DEVICE_ID, BOT_ID, &id, "saved-access-key-002", &body).await.unwrap(),
        receipt
    );
    assert_eq!(effects.load(Ordering::SeqCst), 1);
    service.close().await;
}

/// ts: a known pre-grant stale access issue refusal stays typed and its same-key retry can observe settlement
#[tokio::test]
async fn a_known_pregrant_stale_access_issue_refusal_stays_typed_and_its_samekey_retry_can_observe_settlement() {
    let host = AccessIssueHost::new(vec![issue_card_h()]);
    let stale: HostError = aiden_remote_host::error::ServiceError::new(
        ErrorCode::OperationStale,
        "This folder request changed. Ask again.",
        409,
    )
    .retryable()
    .into();
    host.queue_act(vec![Err(stale), Ok("not_open".to_owned())]);
    let kit = access_kit(Some(host));
    let body = aiden_json::json!({ "action": { "kind": "allow_folder" } });
    let options = ActIssueOptions { access_requests: true };
    let error = kit
        .service
        .act_issue(DEVICE_ID, BOT_ID, "issue_card_1", "stale-issue-key-001", &body, options)
        .await
        .unwrap_err();
    assert_eq!(error.as_service_error().code, ErrorCode::OperationStale);
    assert_eq!(error.as_service_error().status, 409);
    assert!(error.as_service_error().retryable);
    assert_eq!(
        kit.service.act_issue(DEVICE_ID, BOT_ID, "issue_card_1", "stale-issue-key-001", &body, options).await.unwrap(),
        aiden_json::json!({ "result": "not_open" }),
    );
    kit.service.close().await;
}

/// ts: a transient allow_folder failure retries the issue port under the same ledger key only for access
#[tokio::test]
async fn a_transient_allow_folder_failure_retries_the_issue_port_under_the_same_ledger_key_only_for_access() {
    let host = AccessIssueHost::new(vec![issue_card_h()]);
    host.queue_act(vec![Err(HostError::msg("grant journal temporarily unavailable")), Ok("done".to_owned())]);
    let kit = access_kit(Some(host.clone()));
    let body = aiden_json::json!({ "action": { "kind": "allow_folder" } });
    let options = ActIssueOptions { access_requests: true };
    let first = kit
        .service
        .act_issue(DEVICE_ID, BOT_ID, "issue_card_1", "transient-issue-key-001", &body, options)
        .await
        .unwrap_err();
    assert!(first.to_string().contains("grant journal temporarily unavailable"), "{first}");
    assert_eq!(
        kit.service
            .act_issue(DEVICE_ID, BOT_ID, "issue_card_1", "transient-issue-key-001", &body, options)
            .await
            .unwrap(),
        aiden_json::json!({ "result": "done" }),
    );
    // Two port calls: the failed attempt and the retry.
    let calls = host.calls.lock().unwrap().len();
    assert_eq!(calls, 2);
    kit.service.close().await;
}

/// ts: ordinary issue failure retains its existing cached rejection rather than gaining access retry semantics
#[tokio::test]
async fn ordinary_issue_failure_retains_its_existing_cached_rejection_rather_than_gaining_access_retry_semantics() {
    let host = AccessIssueHost::new(vec![issue_card_h()]);
    host.queue_act(vec![Err(HostError::msg("ordinary action failed"))]);
    let kit = access_kit(Some(host.clone()));
    let body = aiden_json::json!({ "action": { "kind": "stop_run" } });
    let options = ActIssueOptions { access_requests: false };
    let first = kit
        .service
        .act_issue(DEVICE_ID, BOT_ID, "issue_card_1", "ordinary-issue-key-001", &body, options)
        .await
        .unwrap_err();
    assert!(first.to_string().contains("ordinary action failed"), "{first}");
    let second = kit
        .service
        .act_issue(DEVICE_ID, BOT_ID, "issue_card_1", "ordinary-issue-key-001", &body, options)
        .await
        .unwrap_err();
    assert_eq!(second.as_service_error().code, ErrorCode::InternalError);
    assert_eq!(host.calls.lock().unwrap().len(), 1);
    kit.service.close().await;
}

/// ts: access dismissal retries the same ledger key after a transient failure
#[tokio::test]
async fn access_dismissal_retries_the_same_ledger_key_after_a_transient_failure() {
    let mut access = issue_card_h();
    access.kind = BotIssueKind::AccessNeeded;
    access.actions = vec![BotIssueAction::DismissAccess, BotIssueAction::OpenSettings { section: "access".to_owned() }];
    let host = AccessIssueHost::new(vec![access]);
    host.queue_act(vec![Err(HostError::msg("access action temporarily unavailable")), Ok("done".to_owned())]);
    let kit = access_kit(Some(host.clone()));
    let body = aiden_json::json!({ "action": { "kind": "dismiss_access" } });
    let options = ActIssueOptions { access_requests: true };
    let first = kit
        .service
        .act_issue(DEVICE_ID, BOT_ID, "issue_card_1", "retry-access-action-key-01", &body, options)
        .await
        .unwrap_err();
    assert!(first.to_string().contains("access action temporarily unavailable"), "{first}");
    assert_eq!(
        kit.service
            .act_issue(DEVICE_ID, BOT_ID, "issue_card_1", "retry-access-action-key-01", &body, options)
            .await
            .unwrap(),
        aiden_json::json!({ "result": "done" }),
    );
    assert_eq!(
        kit.service
            .act_issue(DEVICE_ID, BOT_ID, "issue_card_1", "retry-access-action-key-01", &body, options)
            .await
            .unwrap(),
        aiden_json::json!({ "result": "done" }),
    );
    assert_eq!(host.calls.lock().unwrap().len(), 2, "successful retry remains cached");
    kit.service.close().await;
}

/// ts: D folder approval count cannot break legacy snapshots or leak through SSE
#[tokio::test]
async fn d_folder_approval_count_cannot_break_legacy_snapshots_or_leak_through_sse() {
    let kit = access_kit(None);
    let holder_options = AudienceOptions { access_requests: true, allowed: true, ..AudienceOptions::default() };
    let legacy_options = AudienceOptions { access_requests: true, ..AudienceOptions::default() };
    let mut holder = open_audience_stream(&kit.service, holder_options.clone(), BOT_ID).await;
    let mut legacy = open_audience_stream(&kit.service, legacy_options.clone(), BOT_ID).await;
    holder.until(|s| s.frames.len() == 1, "holder attached").await;
    legacy.until(|s| s.frames.len() == 1, "legacy attached").await;
    let mut input = access_input();
    input.approval_count = Some(3);
    spawn_access(&kit.bridge, input);
    let wait_id = wait_access_pending(&kit.bridge).await;
    let legacy_session = kit.service.session(BOT_ID, legacy_options).await.unwrap();
    let legacy_card = legacy_session.get("accessRequest").expect("legacy access card");
    assert!(legacy_card.get("approvalCount").is_none());
    let holder_session = kit.service.session(BOT_ID, holder_options).await.unwrap();
    assert_eq!(
        holder_session.get("accessRequest").and_then(|c| c.get("approvalCount")).and_then(aiden_json::Value::as_f64),
        Some(3.0)
    );
    let allowed_only =
        kit.service.session(BOT_ID, AudienceOptions { allowed: true, ..AudienceOptions::default() }).await.unwrap();
    assert!(allowed_only.get("accessRequest").is_none());
    holder
        .until(
            |s| {
                s.frames.iter().any(|f| {
                    frame_type(f) == "access_request"
                        && f.get("payload")
                            .and_then(|p| p.get("accessRequest"))
                            .and_then(|c| c.get("approvalCount"))
                            .and_then(aiden_json::Value::as_f64)
                            == Some(3.0)
                })
            },
            "holder folder count",
        )
        .await;
    legacy
        .until(
            |s| {
                s.frames.iter().any(|f| {
                    frame_type(f) == "access_request"
                        && f.get("payload").and_then(|p| p.get("accessRequest")).map(|c| !c.is_null()).unwrap_or(false)
                })
            },
            "legacy folder",
        )
        .await;
    for frame in &legacy.frames {
        assert!(!aiden_json::to_string(frame).contains("approvalCount"));
    }
    assert!(gapless(&holder.frames));
    assert!(gapless(&legacy.frames));
    kit.service
        .answer_access_request(
            DEVICE_ID,
            BOT_ID,
            &wait_id,
            "d-count-answer-key-01",
            &aiden_json::json!({ "choice": "not_now" }),
        )
        .await
        .unwrap();
    holder.close().await;
    legacy.close().await;
    kit.service.close().await;
}

/// ts: D Always counts are holder-only in snapshots/SSE and an offered scoped answer preserves private provenance
#[tokio::test]
async fn d_always_counts_are_holderonly_in_snapshotssse_and_an_offered_scoped_answer_preserves_private_provenance() {
    let approvals = create_bot_approvals(BotApprovalsOptions::new(|_| Ok(())));
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let runtime = runtime_variant(&fake, None, |_| {});
    let harness = bots_harness(None, false);
    let service = AidenRemoteBotSessionService::new(
        AidenRemoteBotSessionOptions::new(harness.bots, runtime_fn(runtime)).with_approvals(approvals_port(&approvals)),
    );
    let allowed = AudienceOptions { allowed: true, ..AudienceOptions::default() };
    let mut holder = open_audience_stream(&service, allowed.clone(), BOT_ID).await;
    let mut legacy = open_audience_stream(&service, AudienceOptions::default(), BOT_ID).await;
    holder.until(|s| s.frames.len() == 1, "holder attached").await;
    legacy.until(|s| s.frames.len() == 1, "legacy attached").await;
    let mut request = BotApprovalRequest::new(
        BOT_ID,
        "allowed-wait-57",
        "call-57",
        "send_note",
        "Send a note",
        "private-fingerprint",
    );
    request.always =
        Some(BotApprovalOffer { key: "[\"connection\",\"private-server\",\"private-tool\"]".to_owned(), count: 3 });
    let wait = approvals.request(request);
    let handle = tokio::spawn(async move { wait.await });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while approvals.pending(Some(BOT_ID)).is_empty() {
        assert!(std::time::Instant::now() < deadline);
        tokio::task::yield_now().await;
    }
    let current = service.session(BOT_ID, allowed.clone()).await.unwrap();
    assert_eq!(
        current.get("approval").and_then(|a| a.get("alwaysCount")).and_then(aiden_json::Value::as_f64),
        Some(3.0)
    );
    let legacy_approval =
        service.session(BOT_ID, AudienceOptions::default()).await.unwrap().get("approval").cloned().unwrap();
    let mut keys: Vec<&str> = legacy_approval.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, vec!["canAllow", "summary", "toolCallId", "toolName", "waitId"]);
    holder
        .until(
            |s| {
                s.frames.iter().any(|f| {
                    frame_type(f) == "approval"
                        && f.get("payload")
                            .and_then(|p| p.get("approval"))
                            .and_then(|a| a.get("alwaysCount"))
                            .and_then(aiden_json::Value::as_f64)
                            == Some(3.0)
                })
            },
            "holder count",
        )
        .await;
    legacy
        .until(
            |s| {
                s.frames.iter().any(|f| {
                    frame_type(f) == "approval"
                        && f.get("payload").and_then(|p| p.get("approval")).is_some_and(|a| !a.is_null())
                })
            },
            "legacy approval",
        )
        .await;
    assert!(!holder.raw.iter().any(|d| d.contains("private-")));
    assert!(!legacy.raw.iter().any(|d| d.contains("alwaysCount")));
    expect_error(
        service
            .respond_approval(DEVICE_ID, "allowed-wait-57", "allow", "no-grant-key-000057", Some("always"), false)
            .await,
        ErrorCode::InvalidRequest,
        400,
    );
    expect_error(
        service
            .respond_approval(DEVICE_ID, "allowed-wait-57", "deny", "deny-scope-key-0057", Some("always"), true)
            .await,
        ErrorCode::InvalidRequest,
        400,
    );
    let answer_body = aiden_json::json!({ "approvalId": "allowed-wait-57", "decision": "allow", "scope": "always" });
    let response = service
        .respond_approval(DEVICE_ID, "allowed-wait-57", "allow", "holder-key-00000057", Some("always"), true)
        .await
        .unwrap();
    let replay = service
        .respond_approval(DEVICE_ID, "allowed-wait-57", "allow", "holder-key-00000057", Some("always"), true)
        .await
        .unwrap();
    assert_eq!(replay, response);
    let _ = answer_body;
    let decision = handle.await.unwrap().unwrap();
    assert_eq!(decision.answer, aiden_bot_runtime::bot_approval_tallies::BotApprovalAnswer::AllowAlways);
    assert_eq!(decision.authorization_fingerprint, "private-fingerprint");
    assert_eq!(decision.id, "allowed-wait-57");
    approvals.decide("allowed-wait-57", "deny", None, None);
    holder.close().await;
    legacy.close().await;
    service.close().await;
}
