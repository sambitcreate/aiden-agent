//! port-of: main/services/bot-runtime/bot-access-requests.test.ts

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use aiden_bot_runtime::bot_access_requests::{
    BotAccessAuthorize, BotAccessRequestInput, BotAccessRequests, answer_outcome_str, create_bot_access_requests,
};
use aiden_bot_runtime::contracts::BotAccessChoice;

use crate::support::{access_input, no_authorize};

fn input() -> BotAccessRequestInput {
    access_input(|input| input.bot_id = "ada".to_owned())
}

fn authorize_none() -> BotAccessAuthorize {
    no_authorize()
}

/// ts: first answer claims the attempt, immutable authorization runs before settlement and public cards hide it
#[tokio::test]
async fn first_answer_claims_the_attempt_immutable_authorization_runs_before_settlement_and_public_cards_hide_it() {
    let bridge = create_bot_access_requests();
    bridge.on_change(|_| panic!("listener failure"));
    let waiting = bridge.request(input());
    let card = bridge.pending(Some("ada"))[0].clone();
    let mut keys: Vec<String> = card.to_value().as_object().unwrap().keys().cloned().collect();
    keys.sort();
    assert_eq!(keys, vec!["botId", "choices", "label", "place", "target", "toolCallId", "waitId", "why"]);
    let started = Arc::new(AtomicBool::new(false));
    let gate = Arc::new(tokio::sync::Notify::new());
    let started_sink = Arc::clone(&started);
    let gate_sink = Arc::clone(&gate);
    let authorize: BotAccessAuthorize = Arc::new(move |captured, _choice| {
        let started = Arc::clone(&started_sink);
        let gate = Arc::clone(&gate_sink);
        Box::pin(async move {
            assert_eq!(captured.authorization.policy_revision, "rev-1");
            started.store(true, Ordering::SeqCst);
            gate.notified().await;
            Ok(None)
        })
    });
    let bridge_for_answer = bridge.clone();
    let wait_id = card.wait_id.clone();
    let answer = tokio::spawn(async move {
        bridge_for_answer.answer("ada", &wait_id, BotAccessChoice::Always, authorize, None).await
    });
    for _ in 0..100 {
        if started.load(Ordering::SeqCst) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    }
    assert!(started.load(Ordering::SeqCst));
    let second: BotAccessAuthorize = Arc::new(|_, _| Box::pin(async { panic!("must not authorize twice") }));
    assert_eq!(
        answer_outcome_str(bridge.answer("ada", &card.wait_id, BotAccessChoice::Once, second, None).await.unwrap()),
        "not_waiting"
    );
    gate.notify_waiters();
    assert_eq!(answer_outcome_str(answer.await.unwrap().unwrap()), "answered");
    let decision = waiting.await.unwrap();
    assert_eq!(decision.choice, BotAccessChoice::Always);
    assert_eq!(decision.wait_id, card.wait_id);
    assert_eq!(
        answer_outcome_str(
            bridge.answer("ada", &card.wait_id, BotAccessChoice::Always, authorize_none(), None).await.unwrap()
        ),
        "saved_for_future"
    );
}

/// ts: unoffered answers and failing authorization keep the card available
#[tokio::test]
async fn unoffered_answers_and_failing_authorization_keep_the_card_available() {
    let bridge = create_bot_access_requests();
    let input = access_input(|input| {
        input.bot_id = "ada".to_owned();
        input.choices = vec![BotAccessChoice::NotNow, BotAccessChoice::Once];
        input.authorization.choices = vec![BotAccessChoice::NotNow, BotAccessChoice::Once];
        input.grant = None;
    });
    let waiting = bridge.request(input);
    let id = bridge.pending(None)[0].wait_id.clone();
    let must_not_run: BotAccessAuthorize = Arc::new(|_, _| Box::pin(async { panic!("must not run") }));
    assert_eq!(
        answer_outcome_str(bridge.answer("ada", &id, BotAccessChoice::Always, must_not_run, None).await.unwrap()),
        "invalid"
    );
    let stale: BotAccessAuthorize =
        Arc::new(|_, _| Box::pin(async { Err(aiden_bot_runtime::error::BotError::new("policy stale")) }));
    let error = bridge.answer("ada", &id, BotAccessChoice::Once, stale, None).await.unwrap_err();
    assert!(error.message().contains("policy stale"));
    assert_eq!(bridge.pending(None)[0].wait_id, id);
    assert_eq!(
        answer_outcome_str(bridge.answer("ada", &id, BotAccessChoice::NotNow, authorize_none(), None).await.unwrap()),
        "answered"
    );
    waiting.await.unwrap();
}

/// ts: live retries reuse an attempt, abort preserves its reason, and reapproval always has a fresh id
#[tokio::test]
async fn live_retries_reuse_an_attempt_abort_preserves_its_reason_and_reapproval_always_has_a_fresh_id() {
    let bridge = create_bot_access_requests();
    let controller = aiden_bot_runtime::error::BotSignal::new();
    let first = bridge.request(access_input(|input| {
        input.bot_id = "ada".to_owned();
        input.signal = Some(controller.clone());
    }));
    let retry = bridge.request(access_input(|input| {
        input.bot_id = "ada".to_owned();
        input.signal = Some(controller.clone());
    }));
    let old_id = bridge.pending(None)[0].wait_id.clone();
    assert_eq!(bridge.pending(None).len(), 1);
    controller.abort("quit");
    assert_eq!(first.await.unwrap_err().message(), "quit");
    assert_eq!(retry.await.unwrap_err().message(), "quit");
    let restarted = bridge.request(input());
    let new_id = bridge.pending(None)[0].wait_id.clone();
    assert_ne!(old_id, new_id);
    assert_eq!(
        answer_outcome_str(bridge.answer("ada", &old_id, BotAccessChoice::Once, authorize_none(), None).await.unwrap()),
        "not_waiting"
    );
    assert_eq!(
        answer_outcome_str(bridge.answer("ada", &new_id, BotAccessChoice::Once, authorize_none(), None).await.unwrap()),
        "answered"
    );
    restarted.await.unwrap();
    let again = bridge.request(input());
    let third = bridge.pending(None)[0].wait_id.clone();
    assert_ne!(third, new_id);
    assert_eq!(
        answer_outcome_str(
            bridge.answer("ada", &third, BotAccessChoice::NotNow, authorize_none(), None).await.unwrap()
        ),
        "answered"
    );
    again.await.unwrap();
    let _ = BotAccessRequests::new();
}

// ---------------------------------------------------------------------------
// Authorization, receipt recovery and folder publication integration cases.
// ---------------------------------------------------------------------------

use std::future::Future;
use std::pin::Pin;
use std::sync::Mutex;
use std::sync::atomic::{AtomicI64, AtomicUsize};

use aiden_approvals::rules::{MemoryRulesStore, ToolApprovalRuleBook, empty_tool_approval_rules_document};
use aiden_bot_runtime::bot_access_authorization::{
    BotAccessAdmission, BotAccessAuthorizer, BotAccessAuthorizerDeps, BotAccessDecisionSettlement,
    BotAccessDecisionSettlementDeps, BotAccessRevalidatorDeps, create_bot_access_authorizer,
    create_bot_access_revalidator,
};
use aiden_bot_runtime::bot_access_requests::{
    BotAccessAuthorizationReceipt, BotAccessDecision, BotAccessOwner, BotAccessRequestPrompt, BotAccessSettle,
    BotAccessTallyProof, stale_error,
};
use aiden_bot_runtime::bot_access_target::{BotAccessAlways, BotAccessResolution};
use aiden_bot_runtime::bot_allow_list::{
    BotAllowList, BotAllowListDeps, BotFolderApprovalInput, BotFolderApprovalReceipt, FolderAnswer,
    create_bot_allow_list,
};
use aiden_bot_runtime::bot_approval_tallies::{
    BotApprovalAnswer, BotApprovalOrigin, BotApprovalSource, create_bot_approval_tallies,
};
use aiden_bot_runtime::bot_approvals::{BotApprovalsOptions, create_bot_approvals};
use aiden_bot_runtime::bot_run_access::BotRunAccess;
use aiden_bot_runtime::contracts::{BotAccessAuthorization, BotAccessTarget};
use aiden_bot_runtime::error::{BotError, BotResult, BotSignal};
use aiden_bots::folder_grant_journal::{
    BOT_FOLDER_GRANT_JOURNAL_READ_ERROR, BOT_FOLDER_GRANT_JOURNAL_REPAIR_ERROR, BotFolderGrantInput,
    BotFolderGrantJournal, BotFolderGrantRecord, FileBotFolderGrantJournal, FolderIdentity,
};

use crate::support::wait_until;

fn ids(list: &[&str]) -> Vec<Option<String>> {
    list.iter().map(|id| Some((*id).to_owned())).collect()
}

fn ts_input() -> BotAccessRequestInput {
    access_input(|input| {
        input.bot_id = "ada".to_owned();
        input.tool_call_id = "call".to_owned();
        input.logical_request_id = "logical-1".to_owned();
        input.target = BotAccessTarget::Folder;
        input.label = "Taxes".to_owned();
        input.place = Some("~/Taxes".to_owned());
        input.why = "Prepare a return".to_owned();
        input.choices = vec![BotAccessChoice::NotNow, BotAccessChoice::Always, BotAccessChoice::Once];
        input.approval_count = None;
        input.authorization = BotAccessAuthorization {
            policy_revision: "rev1".to_owned(),
            request_ids: vec!["r1".to_owned()],
            target: BotAccessTarget::Folder,
            root: "/Taxes".to_owned(),
            identity: Some(aiden_bots::plans::model::AccessIdentity { device: "1".to_owned(), inode: "2".to_owned() }),
            root_id: None,
            choices: vec![BotAccessChoice::NotNow, BotAccessChoice::Always, BotAccessChoice::Once],
            inventory_revision: None,
        };
        input.grant = Some(aiden_bot_runtime::bot_access_requests::BotAccessGrant {
            folder_path: "/Taxes".to_owned(),
            root_id: None,
        });
        input.owner = None;
        input.signal = None;
    })
}

fn ts_prompt(wait_id: &str) -> BotAccessRequestPrompt {
    let input = ts_input();
    BotAccessRequestPrompt {
        bot_id: input.bot_id,
        wait_id: wait_id.to_owned(),
        tool_call_id: input.tool_call_id,
        logical_request_id: input.logical_request_id,
        authorization_fingerprint: Some("fp".to_owned()),
        target: input.target,
        label: input.label,
        place: input.place,
        why: input.why,
        choices: input.choices,
        approval_count: input.approval_count,
        authorization: input.authorization,
        grant: input.grant,
        owner: None,
    }
}

fn ok_owner(deadline: i64, signal: BotSignal) -> BotAccessOwner {
    BotAccessOwner { signal, deadline, validate: Arc::new(|| Box::pin(async { Ok(()) })) }
}

fn folder_resolution(inode: &str, always: BotAccessAlways) -> BotAccessResolution {
    BotAccessResolution::Folder {
        root: std::path::PathBuf::from("/Taxes"),
        label: "Taxes".to_owned(),
        place: "/Taxes".to_owned(),
        device: "1".to_owned(),
        inode: inode.to_owned(),
        always,
        inventory_revision: None,
    }
}

type AuthorizeFn = BotAccessAuthorize;

struct Deferred {
    sender: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    receiver: tokio::sync::Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
}
impl Deferred {
    fn new() -> Arc<Self> {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        Arc::new(Self { sender: Mutex::new(Some(sender)), receiver: tokio::sync::Mutex::new(Some(receiver)) })
    }
    fn release(&self) {
        if let Some(sender) = self.sender.lock().unwrap().take() {
            let _ = sender.send(());
        }
    }
    async fn wait(&self) {
        if let Some(receiver) = self.receiver.lock().await.take() {
            let _ = receiver.await;
        }
    }
}

/// ts: Always publication survives owner abort and its retry acknowledges without reauthorizing
#[tokio::test]
async fn always_publication_survives_owner_abort_and_its_retry_acknowledges_without_reauthorizing() {
    let bridge = create_bot_access_requests();
    let controller = BotSignal::new();
    let store = BotRunAccess::new(|| 1);
    let published = Deferred::new();
    let gate = Deferred::new();
    let saves = Arc::new(AtomicUsize::new(0));
    let mut input = ts_input();
    input.signal = Some(controller.clone());
    input.owner = Some(ok_owner(now_ms() + 60_000, controller.clone()));
    let waiting = bridge.request(input);
    let stopped = tokio::spawn(waiting);
    let id = bridge.pending(None)[0].wait_id.clone();
    let saves_c = Arc::clone(&saves);
    let published_c = Arc::clone(&published);
    let gate_c = Arc::clone(&gate);
    let authorize = create_bot_access_authorizer(BotAccessAuthorizerDeps {
        now: Arc::new(|| 1),
        audience_id: "desktop".to_owned(),
        run_access: store.clone(),
        resolve_target: Arc::new(|_| Box::pin(async { Ok(folder_resolution("2", BotAccessAlways::New)) })),
        revalidate: Arc::new(|_, _| Box::pin(async { Ok(()) })),
        grant_folder: Arc::new(move |_, _| {
            let saves = Arc::clone(&saves_c);
            let published = Arc::clone(&published_c);
            let gate = Arc::clone(&gate_c);
            Box::pin(async move {
                saves.fetch_add(1, Ordering::SeqCst);
                published.release();
                gate.wait().await;
                Ok("rev2".to_owned())
            })
        }),
        folder_committed: None,
        changed: Arc::new(|_| {}),
        capture_decision: None,
    });
    let bridge_c = bridge.clone();
    let id_c = id.clone();
    let answer =
        tokio::spawn(async move { bridge_c.answer("ada", &id_c, BotAccessChoice::Always, authorize, None).await });
    wait_until(|| published.sender.lock().unwrap().is_none()).await;
    controller.abort("stop");
    gate.release();
    assert_eq!(answer_outcome_str(answer.await.unwrap().unwrap()), "saved_for_future");
    assert_eq!(stopped.await.unwrap().unwrap_err().message(), "stop");
    assert!(bridge.pending(None).is_empty());
    assert!(store.location("ada", &ids(&["r1"]), "rev2").is_none());
    let must_not_regrant: AuthorizeFn = Arc::new(|_, _| Box::pin(async { panic!("must not regrant") }));
    assert_eq!(
        answer_outcome_str(bridge.answer("ada", &id, BotAccessChoice::Always, must_not_regrant, None).await.unwrap()),
        "saved_for_future"
    );
    assert_eq!(saves.load(Ordering::SeqCst), 1);
    assert_eq!(
        answer_outcome_str(bridge.answer("ada", &id, BotAccessChoice::Once, authorize_none(), None).await.unwrap()),
        "not_waiting"
    );
    fn now_ms() -> i64 {
        aiden_bot_runtime::error::now_ms()
    }
}

/// ts: changed authorization withdraws an old attempt and caller mutation cannot alter its captured snapshot
#[tokio::test]
async fn changed_authorization_withdraws_an_old_attempt_and_caller_mutation_cannot_alter_its_captured_snapshot() {
    let bridge = create_bot_access_requests();
    let mut mutable = ts_input();
    let old = bridge.request(mutable.clone());
    let old_id = bridge.pending(None)[0].wait_id.clone();
    mutable.authorization.policy_revision = "rev2".to_owned();
    let fresh = bridge.request(mutable.clone());
    let id = bridge.pending(None)[0].wait_id.clone();
    assert_ne!(old_id, id);
    let old_err = old.await.unwrap_err();
    assert!(
        old_err.message().contains("changed") || old_err.message().contains("asked again"),
        "{}",
        old_err.message()
    );
    mutable.authorization.policy_revision = "rev3".to_owned();
    let authorize: AuthorizeFn = Arc::new(|snapshot, _| {
        Box::pin(async move {
            assert_eq!(snapshot.authorization.policy_revision, "rev2");
            Ok(None)
        })
    });
    assert_eq!(
        answer_outcome_str(bridge.answer("ada", &id, BotAccessChoice::Once, authorize, None).await.unwrap()),
        "answered"
    );
    fresh.await.unwrap();
}

/// ts: once and Always revalidate immutable policy, inode and owner before issuing their one run grant
#[tokio::test]
async fn once_and_always_revalidate_immutable_policy_inode_and_owner_before_issuing_their_one_run_grant() {
    for choice in [BotAccessChoice::Once, BotAccessChoice::Always] {
        for race in ["none", "policy", "inode", "late-inode", "expired", "abort", "publish-race"] {
            let revision = Arc::new(Mutex::new("rev1".to_owned()));
            let now = Arc::new(AtomicI64::new(1));
            let inode = Arc::new(Mutex::new("2".to_owned()));
            let changes = Arc::new(AtomicUsize::new(0));
            let saves = Arc::new(AtomicUsize::new(0));
            let revalidations = Arc::new(AtomicUsize::new(0));
            let controller = BotSignal::new();
            let now_store = Arc::clone(&now);
            let store = BotRunAccess::new(move || now_store.load(Ordering::SeqCst));
            let mut card = ts_prompt("attempt-1");
            card.owner = Some(ok_owner(100, controller.clone()));
            if race == "policy" {
                *revision.lock().unwrap() = "changed".to_owned();
            }
            if race == "inode" {
                *inode.lock().unwrap() = "3".to_owned();
            }
            if race == "expired" {
                now.store(100, Ordering::SeqCst);
            }
            if race == "abort" {
                controller.abort("stop");
            }
            let revision_c = Arc::clone(&revision);
            let revalidation_c = Arc::clone(&revalidations);
            let inode_c = Arc::clone(&inode);
            let save_c = Arc::clone(&saves);
            let revision_c2 = Arc::clone(&revision);
            let change_c = Arc::clone(&changes);
            let inode_c2 = Arc::clone(&inode);
            let race_revalidate = race.to_owned();
            let race_grant = race.to_owned();
            let now_authorizer = Arc::clone(&now);
            let authorize = create_bot_access_authorizer(BotAccessAuthorizerDeps {
                now: Arc::new(move || now_authorizer.load(Ordering::SeqCst)),
                audience_id: "desktop".to_owned(),
                run_access: store.clone(),
                revalidate: Arc::new(move |_, expected| {
                    let revision = Arc::clone(&revision_c);
                    let revalidations = Arc::clone(&revalidation_c);
                    let inode = Arc::clone(&inode_c);
                    let race = race_revalidate.clone();
                    Box::pin(async move {
                        if *revision.lock().unwrap() != expected {
                            return Err(BotError::new("policy changed"));
                        }
                        if revalidations.fetch_add(1, Ordering::SeqCst) + 1 == 2 && race == "late-inode" {
                            *inode.lock().unwrap() = "3".to_owned();
                        }
                        Ok(())
                    })
                }),
                resolve_target: Arc::new(move |_| {
                    let inode = Arc::clone(&inode_c2);
                    Box::pin(async move { Ok(folder_resolution(&inode.lock().unwrap(), BotAccessAlways::New)) })
                }),
                grant_folder: Arc::new(move |input, owner| {
                    let revision = Arc::clone(&revision_c2);
                    let saves = Arc::clone(&save_c);
                    let race = race_grant.clone();
                    Box::pin(async move {
                        assert_eq!(input.operation_id, "attempt-1");
                        assert_eq!(input.expected_revision, "rev1");
                        owner()?;
                        saves.fetch_add(1, Ordering::SeqCst);
                        *revision.lock().unwrap() = if race == "publish-race" { "rev3" } else { "rev2" }.to_owned();
                        Ok("rev2".to_owned())
                    })
                }),
                folder_committed: None,
                changed: Arc::new(move |_| {
                    change_c.fetch_add(1, Ordering::SeqCst);
                }),
                capture_decision: None,
            });
            let fails = (!["none", "publish-race"].contains(&race))
                || (choice == BotAccessChoice::Always && race == "publish-race");
            let special = choice == BotAccessChoice::Always && (race == "publish-race" || race == "late-inode");
            if special {
                let receipt = authorize(card.clone(), choice).await.unwrap();
                assert_eq!(receipt.and_then(|receipt| receipt.saved_for_future), Some(true));
                assert!(store.location("ada", &ids(&["r1"]), &revision.lock().unwrap()).is_none());
                assert_eq!(saves.load(Ordering::SeqCst), 1);
                assert_eq!(changes.load(Ordering::SeqCst), 1);
            } else if fails {
                let error = authorize(card.clone(), choice).await.unwrap_err();
                let message = error.message().to_ascii_lowercase();
                assert!(message.contains("changed") || message.contains("active"), "{race}: {message}");
                assert!(store.location("ada", &ids(&["r1"]), &revision.lock().unwrap()).is_none());
                assert_eq!(changes.load(Ordering::SeqCst), 0);
                assert_eq!(saves.load(Ordering::SeqCst), 0);
            } else {
                authorize(card.clone(), choice).await.unwrap();
                let revision_now = revision.lock().unwrap().clone();
                assert_eq!(
                    store.location("ada", &ids(&["r1"]), &revision_now).map(|l| l.root),
                    Some(std::path::PathBuf::from("/Taxes"))
                );
                assert_eq!(changes.load(Ordering::SeqCst), 1);
                assert_eq!(saves.load(Ordering::SeqCst), if choice == BotAccessChoice::Always { 1 } else { 0 });
                now.store(100, Ordering::SeqCst);
                assert!(
                    store.location("ada", &ids(&["r1"]), &revision_now).is_none(),
                    "owner deadline bounds a grant before 60 minutes"
                );
            }
        }
    }
}

/// ts: abort during asynchronous authorization cannot issue a late run grant
#[tokio::test]
async fn abort_during_asynchronous_authorization_cannot_issue_a_late_run_grant() {
    let bridge = create_bot_access_requests();
    let controller = BotSignal::new();
    let store = BotRunAccess::new(|| 1);
    let gate = Deferred::new();
    let mut input = ts_input();
    input.signal = Some(controller.clone());
    input.owner = Some(ok_owner(aiden_bot_runtime::error::now_ms() + 60_000, controller.clone()));
    let waiting = bridge.request(input);
    let rejected = tokio::spawn(waiting);
    let id = bridge.pending(None)[0].wait_id.clone();
    let gate_c = Arc::clone(&gate);
    let store_c = store.clone();
    let started = Arc::new(AtomicBool::new(false));
    let started_c = Arc::clone(&started);
    let authorize = create_bot_access_authorizer(BotAccessAuthorizerDeps {
        now: Arc::new(|| 1),
        audience_id: "desktop".to_owned(),
        run_access: store,
        revalidate: Arc::new(|_, _| Box::pin(async { Ok(()) })),
        resolve_target: Arc::new(move |_| {
            let gate = Arc::clone(&gate_c);
            let started = Arc::clone(&started_c);
            Box::pin(async move {
                started.store(true, Ordering::SeqCst);
                gate.wait().await;
                Ok(folder_resolution("2", BotAccessAlways::New))
            })
        }),
        grant_folder: Arc::new(|_, _| Box::pin(async { Err(BotError::new("not called")) })),
        folder_committed: None,
        changed: Arc::new(|_| {}),
        capture_decision: None,
    });
    let bridge_c = bridge.clone();
    let answer = tokio::spawn(async move { bridge_c.answer("ada", &id, BotAccessChoice::Once, authorize, None).await });
    wait_until(|| started.load(Ordering::SeqCst)).await;
    controller.abort("stop");
    gate.release();
    let error = answer.await.unwrap().unwrap_err();
    assert!(error.message().to_ascii_lowercase().contains("active"), "{}", error.message());
    let rejected = rejected.await.unwrap().unwrap_err();
    assert!(rejected.message().contains("stop"), "{}", rejected.message());
    assert!(store_c.location("ada", &ids(&["r1"]), "rev1").is_none());
    assert!(bridge.pending(None).is_empty());
}

/// ts: known pre-effect stale refusal removes the card; transient errors leave it answerable
#[tokio::test]
async fn known_pre_effect_stale_refusal_removes_the_card_transient_errors_leave_it_answerable() {
    let bridge = create_bot_access_requests();
    let waiting = bridge.request(ts_input());
    let withdrawn = tokio::spawn(waiting);
    let id = bridge.pending(None)[0].wait_id.clone();
    let transient: AuthorizeFn = Arc::new(|_, _| Box::pin(async { Err(BotError::new("disk busy")) }));
    let error = bridge.answer("ada", &id, BotAccessChoice::Once, transient, None).await.unwrap_err();
    assert!(error.message().contains("disk busy"));
    assert_eq!(bridge.pending(None).len(), 1);
    let stale: AuthorizeFn = Arc::new(|_, _| Box::pin(async { Err(stale_error("folder changed")) }));
    let error = bridge.answer("ada", &id, BotAccessChoice::Once, stale, None).await.unwrap_err();
    assert!(error.is_stale(), "{}", error.message());
    let outcome = withdrawn.await.unwrap();
    assert!(outcome.unwrap_err().is_stale());
    assert!(bridge.pending(None).is_empty());
}

/// ts: a retained Always retry acknowledges committed history before stale owner or policy checks
#[tokio::test]
async fn a_retained_always_retry_acknowledges_committed_history_before_stale_owner_or_policy_checks() {
    let bridge = create_bot_access_requests();
    let controller = BotSignal::new();
    let store = BotRunAccess::new(|| 1);
    let committed = Arc::new(AtomicBool::new(false));
    let receipt_readable = Arc::new(AtomicBool::new(true));
    let saves = Arc::new(AtomicUsize::new(0));
    let committed_c = Arc::clone(&committed);
    let saves_c = Arc::clone(&saves);
    let committed_c2 = Arc::clone(&committed);
    let readable_c2 = Arc::clone(&receipt_readable);
    let committed_fc = Arc::clone(&committed);
    let readable_fc = Arc::clone(&receipt_readable);
    let authorize = create_bot_access_authorizer(BotAccessAuthorizerDeps {
        now: Arc::new(|| 1),
        audience_id: "desktop".to_owned(),
        run_access: store.clone(),
        revalidate: Arc::new(move |_, _| {
            let committed = Arc::clone(&committed_c);
            Box::pin(async move {
                if committed.load(Ordering::SeqCst) { Err(stale_error("policy changed after save")) } else { Ok(()) }
            })
        }),
        resolve_target: Arc::new(|_| Box::pin(async { Ok(folder_resolution("2", BotAccessAlways::New)) })),
        grant_folder: Arc::new(move |_, _| {
            let saves = Arc::clone(&saves_c);
            let committed = Arc::clone(&committed_c2);
            let readable = Arc::clone(&readable_c2);
            Box::pin(async move {
                saves.fetch_add(1, Ordering::SeqCst);
                committed.store(true, Ordering::SeqCst);
                readable.store(false, Ordering::SeqCst);
                Err(BotError::new("receipt lookup unavailable"))
            })
        }),
        folder_committed: Some(Arc::new(move |_, _| {
            let committed = Arc::clone(&committed_fc);
            let readable = Arc::clone(&readable_fc);
            Box::pin(async move {
                if !readable.load(Ordering::SeqCst) {
                    return Err(BotError::new("journal busy"));
                }
                Ok(committed.load(Ordering::SeqCst))
            })
        })),
        changed: Arc::new(|_| {}),
        capture_decision: None,
    });
    let mut input = ts_input();
    input.owner = Some(ok_owner(1_000_000, controller.clone()));
    let waiting = bridge.request(input);
    let outcome = tokio::spawn(waiting);
    let id = bridge.pending(None)[0].wait_id.clone();
    let error = bridge.answer("ada", &id, BotAccessChoice::Always, authorize.clone(), None).await.unwrap_err();
    assert!(error.message().contains("journal busy"), "{}", error.message());
    assert_eq!(bridge.pending(None)[0].wait_id, id);
    receipt_readable.store(true, Ordering::SeqCst);
    controller.abort("aborted");
    assert_eq!(
        answer_outcome_str(bridge.answer("ada", &id, BotAccessChoice::Always, authorize, None).await.unwrap()),
        "saved_for_future"
    );
    let decision = outcome.await.unwrap().unwrap();
    assert_eq!(decision.choice, BotAccessChoice::Always);
    assert_eq!(decision.wait_id, id);
    assert_eq!(decision.saved_for_future, Some(true));
    assert_eq!(saves.load(Ordering::SeqCst), 1);
    assert!(store.location("ada", &ids(&["r1"]), "rev1").is_none());
}

/// ts: post-publication owner invalidation settles live tool wait with saved-for-future receipt
#[tokio::test]
async fn post_publication_owner_invalidation_settles_live_tool_wait_with_saved_for_future_receipt() {
    let bridge = create_bot_access_requests();
    let store = BotRunAccess::new(|| 1);
    let current = Arc::new(AtomicBool::new(true));
    let controller = BotSignal::new();
    let current_owner = Arc::clone(&current);
    let mut input = ts_input();
    input.signal = Some(controller.clone());
    input.owner = Some(BotAccessOwner {
        signal: controller.clone(),
        deadline: aiden_bot_runtime::error::now_ms() + 60_000,
        validate: Arc::new(move || {
            let current = Arc::clone(&current_owner);
            Box::pin(
                async move { if !current.load(Ordering::SeqCst) { Err(stale_error("owner changed")) } else { Ok(()) } },
            )
        }),
    });
    let waiting = bridge.request(input);
    let id = bridge.pending(None)[0].wait_id.clone();
    let current_grant = Arc::clone(&current);
    let authorize = create_bot_access_authorizer(BotAccessAuthorizerDeps {
        now: Arc::new(|| 1),
        audience_id: "desktop".to_owned(),
        run_access: store.clone(),
        resolve_target: Arc::new(|_| Box::pin(async { Ok(folder_resolution("2", BotAccessAlways::New)) })),
        revalidate: Arc::new(|_, _| Box::pin(async { Ok(()) })),
        grant_folder: Arc::new(move |_, _| {
            let current = Arc::clone(&current_grant);
            Box::pin(async move {
                current.store(false, Ordering::SeqCst);
                Ok("rev2".to_owned())
            })
        }),
        folder_committed: None,
        changed: Arc::new(|_| {}),
        capture_decision: None,
    });
    assert_eq!(
        answer_outcome_str(bridge.answer("ada", &id, BotAccessChoice::Always, authorize, None).await.unwrap()),
        "saved_for_future"
    );
    let decision = waiting.await.unwrap();
    assert_eq!(decision.saved_for_future, Some(true));
    assert!(bridge.pending(None).is_empty());
    assert!(store.location("ada", &ids(&["r1"]), "rev2").is_none());
}

/// ts: abort between successful Always authorization and bridge settlement still acknowledges publication
#[tokio::test]
async fn abort_between_successful_always_authorization_and_bridge_settlement_still_acknowledges_publication() {
    let bridge = create_bot_access_requests();
    let controller = BotSignal::new();
    let mut input = ts_input();
    input.signal = Some(controller.clone());
    let waiting = bridge.request(input);
    let stopped = tokio::spawn(waiting);
    let id = bridge.pending(None)[0].wait_id.clone();
    let controller_c = controller.clone();
    let authorize: AuthorizeFn = Arc::new(move |_, _| {
        let controller = controller_c.clone();
        Box::pin(async move {
            controller.abort("stop");
            Ok(None)
        })
    });
    assert_eq!(
        answer_outcome_str(bridge.answer("ada", &id, BotAccessChoice::Always, authorize, None).await.unwrap()),
        "saved_for_future"
    );
    let error = stopped.await.unwrap().unwrap_err();
    assert!(error.message().contains("stop"), "{}", error.message());
    let must_not_publish: AuthorizeFn = Arc::new(|_, _| Box::pin(async { panic!("must not publish twice") }));
    assert_eq!(
        answer_outcome_str(bridge.answer("ada", &id, BotAccessChoice::Always, must_not_publish, None).await.unwrap()),
        "saved_for_future"
    );
}

/// ts: runtime admission drift withdraws every choice without a decline, while a named impostor remains retryable
#[tokio::test]
async fn runtime_admission_drift_withdraws_every_choice_without_a_decline_while_a_named_impostor_remains_retryable() {
    for choice in [BotAccessChoice::Once, BotAccessChoice::Always, BotAccessChoice::NotNow] {
        for classification in ["capability_changed", "model_changed", "access_unavailable", "provider_mismatch"] {
            for phase in ["admit", "beforeEffect"] {
                let released = Arc::new(AtomicUsize::new(0));
                let bridge = create_bot_access_requests();
                let store = BotRunAccess::new(|| 1);
                let mut input = ts_input();
                input.owner = Some(ok_owner(aiden_bot_runtime::error::now_ms() + 60_000, BotSignal::new()));
                let waiting = bridge.request(input);
                let outcome = tokio::spawn(waiting);
                let id = bridge.pending(None)[0].wait_id.clone();
                let released_admit = Arc::clone(&released);
                let classification_admit = classification.to_owned();
                let classification_effect = classification.to_owned();
                let phase_s = phase.to_owned();
                let admit = Arc::new(
                    move |_: String,
                          _: String|
                          -> Pin<Box<dyn Future<Output = BotResult<BotAccessAdmission>> + Send>> {
                        let released = Arc::clone(&released_admit);
                        let classification = classification_admit.clone();
                        let effect_classification = classification_effect.clone();
                        let phase = phase_s.clone();
                        Box::pin(async move {
                            if phase == "admit" {
                                return Err(BotError::RuntimeAuthority {
                                    classification,
                                    message: "admission refused".to_owned(),
                                });
                            }
                            Ok(BotAccessAdmission {
                                access_mode: "custom".to_owned(),
                                files_mode: "scoped".to_owned(),
                                revalidate_before_effect: Arc::new(move || {
                                    Err(BotError::RuntimeAuthority {
                                        classification: effect_classification.clone(),
                                        message: "effect refused".to_owned(),
                                    })
                                }),
                                release: Arc::new(move || {
                                    released.fetch_add(1, Ordering::SeqCst);
                                }),
                            })
                        })
                    },
                );
                let revalidate = create_bot_access_revalidator(BotAccessRevalidatorDeps {
                    policy_revision: Arc::new(|_| Box::pin(async { Ok("rev1".to_owned()) })),
                    canonical_chat_id: Arc::new(|_| Box::pin(async { Ok(Some("chat".to_owned())) })),
                    admit,
                });
                let authorize = create_bot_access_authorizer(BotAccessAuthorizerDeps {
                    now: Arc::new(|| 1),
                    audience_id: "desktop".to_owned(),
                    run_access: store.clone(),
                    revalidate,
                    resolve_target: Arc::new(|_| {
                        Box::pin(async { Err(BotError::new("must not resolve after admission refusal")) })
                    }),
                    grant_folder: Arc::new(|_, _| Box::pin(async { Err(BotError::new("must not publish")) })),
                    folder_committed: None,
                    changed: Arc::new(|_| {}),
                    capture_decision: None,
                });
                let answer_error = bridge.answer("ada", &id, choice, authorize, None).await.unwrap_err();
                assert!(answer_error.is_stale(), "{choice:?} {classification} {phase}: {}", answer_error.message());
                assert!(bridge.pending(None).is_empty());
                let waiting_error = outcome.await.unwrap().unwrap_err();
                assert!(waiting_error.is_stale());
                assert!(!store.declined("ada", &ids(&["r1"]), "/Taxes"));
                assert_eq!(released.load(Ordering::SeqCst), if phase == "beforeEffect" { 1 } else { 0 });
            }
        }
    }
    let store = BotRunAccess::new(|| 1);
    let authorize = create_bot_access_authorizer(BotAccessAuthorizerDeps {
        now: Arc::new(|| 1),
        audience_id: "desktop".to_owned(),
        run_access: store,
        revalidate: Arc::new(|_, _| Box::pin(async { Err(BotError::new("temporary database outage")) })),
        resolve_target: Arc::new(|_| Box::pin(async { Err(BotError::new("unreached")) })),
        grant_folder: Arc::new(|_, _| Box::pin(async { Ok("rev2".to_owned()) })),
        folder_committed: None,
        changed: Arc::new(|_| {}),
        capture_decision: None,
    });
    let mut prompt = ts_prompt("attempt");
    prompt.owner = Some(ok_owner(100, BotSignal::new()));
    let error = authorize(prompt, BotAccessChoice::Once).await.unwrap_err();
    assert_eq!(error.message(), "temporary database outage");
    assert!(!error.is_stale());
}

/// ts: every still-pending choice acknowledges an earlier Always publication after receipt recovery
#[tokio::test]
async fn every_still_pending_choice_acknowledges_an_earlier_always_publication_after_receipt_recovery() {
    for choice in [BotAccessChoice::Once, BotAccessChoice::NotNow, BotAccessChoice::Always] {
        let bridge = create_bot_access_requests();
        let store = BotRunAccess::new(|| 1);
        let readable = Arc::new(AtomicBool::new(true));
        let publications = Arc::new(AtomicUsize::new(0));
        let temporary_grants = Arc::new(AtomicUsize::new(0));
        let records: Arc<Mutex<Vec<BotFolderGrantRecord>>> = Arc::new(Mutex::new(Vec::new()));
        let records_j = Arc::clone(&records);
        let readable_j = Arc::clone(&readable);
        let folder_committed = Arc::new(
            move |bot_id: String, operation_id: String| -> Pin<Box<dyn Future<Output = BotResult<bool>> + Send>> {
                let records = Arc::clone(&records_j);
                let readable = Arc::clone(&readable_j);
                Box::pin(async move {
                    if !readable.load(Ordering::SeqCst) {
                        return Err(BotError::JournalRead("journal unavailable".to_owned()));
                    }
                    let list = records.lock().unwrap().clone();
                    Ok(list.iter().any(|record| {
                        record.state == "committed"
                            && record.input.bot_id == bot_id
                            && record.input.operation_id == operation_id
                    }))
                })
            },
        );
        let publications_c = Arc::clone(&publications);
        let publications_grant = Arc::clone(&publications);
        let records_grant = Arc::clone(&records);
        let readable_grant = Arc::clone(&readable);
        let authorize = create_bot_access_authorizer(BotAccessAuthorizerDeps {
            now: Arc::new(|| 1),
            audience_id: "desktop".to_owned(),
            run_access: store.clone(),
            revalidate: Arc::new(move |_, _| {
                let publications = Arc::clone(&publications_c);
                Box::pin(async move {
                    if publications.load(Ordering::SeqCst) > 0 { Err(stale_error("old policy")) } else { Ok(()) }
                })
            }),
            resolve_target: Arc::new(|_| Box::pin(async { Ok(folder_resolution("2", BotAccessAlways::New)) })),
            grant_folder: Arc::new(move |input, _| {
                let publications = Arc::clone(&publications_grant);
                let records = Arc::clone(&records_grant);
                let readable = Arc::clone(&readable_grant);
                Box::pin(async move {
                    publications.fetch_add(1, Ordering::SeqCst);
                    records.lock().unwrap().push(BotFolderGrantRecord {
                        input,
                        root_id: "taxes".to_owned(),
                        owns_root: true,
                        state: "committed".to_owned(),
                        option_id: Some("option".to_owned()),
                        result_revision: Some("rev2".to_owned()),
                    });
                    readable.store(false, Ordering::SeqCst);
                    Err(BotError::new("receipt unavailable"))
                })
            }),
            folder_committed: Some(folder_committed),
            changed: Arc::new(|_| {}),
            capture_decision: None,
        });
        let mut input = ts_input();
        input.owner = Some(ok_owner(aiden_bot_runtime::error::now_ms() + 60_000, BotSignal::new()));
        let waiting = bridge.request(input);
        let outcome = tokio::spawn(waiting);
        let id = bridge.pending(None)[0].wait_id.clone();
        let error = bridge.answer("ada", &id, BotAccessChoice::Always, authorize.clone(), None).await.unwrap_err();
        assert!(error.is_journal_read(), "{:?}", error.message());
        assert_eq!(bridge.pending(None)[0].wait_id, id);
        readable.store(true, Ordering::SeqCst);
        assert_eq!(
            answer_outcome_str(bridge.answer("ada", &id, choice, authorize, None).await.unwrap()),
            "saved_for_future"
        );
        let decision = outcome.await.unwrap().unwrap();
        assert_eq!(decision.choice, BotAccessChoice::Always);
        assert_eq!(decision.wait_id, id);
        assert_eq!(decision.saved_for_future, Some(true));
        assert_eq!(publications.load(Ordering::SeqCst), 1);
        assert_eq!(temporary_grants.load(Ordering::SeqCst), 0);
        assert!(store.location("ada", &ids(&["r1"]), "rev2").is_none());
        assert!(!store.declined("ada", &ids(&["r1"]), "/Taxes"));
    }
}

/// ts: cards that cannot offer Always do not read the folder journal for Once or Not now
#[tokio::test]
async fn cards_that_cannot_offer_always_do_not_read_the_folder_journal_for_once_or_not_now() {
    for target in ["whole_mac", "home"] {
        for choice in [BotAccessChoice::Once, BotAccessChoice::NotNow] {
            let bridge = create_bot_access_requests();
            let store = BotRunAccess::new(|| 1);
            let journal_reads = Arc::new(AtomicUsize::new(0));
            let mut input = ts_input();
            input.grant = None;
            input.choices = vec![BotAccessChoice::NotNow, BotAccessChoice::Once];
            input.authorization.choices = vec![BotAccessChoice::NotNow, BotAccessChoice::Once];
            if target == "whole_mac" {
                input.target = BotAccessTarget::WholeMac;
                input.label = "your whole Mac".to_owned();
                input.place = None;
                input.authorization.target = BotAccessTarget::WholeMac;
                input.authorization.root = "/".to_owned();
                input.authorization.identity = None;
            }
            input.owner = Some(ok_owner(aiden_bot_runtime::error::now_ms() + 60_000, BotSignal::new()));
            let waiting = bridge.request(input);
            let id = bridge.pending(None)[0].wait_id.clone();
            let reads = Arc::clone(&journal_reads);
            let target_s = target.to_owned();
            let authorize = create_bot_access_authorizer(BotAccessAuthorizerDeps {
                now: Arc::new(|| 1),
                audience_id: "desktop".to_owned(),
                run_access: store,
                revalidate: Arc::new(|_, _| Box::pin(async { Ok(()) })),
                resolve_target: Arc::new(move |_| {
                    let target = target_s.clone();
                    Box::pin(async move {
                        if target == "whole_mac" {
                            Ok(BotAccessResolution::WholeMac)
                        } else {
                            Ok(folder_resolution(
                                "2",
                                BotAccessAlways::None {
                                    reason: aiden_bot_runtime::bot_access_target::BotAccessAlwaysReason::Home,
                                },
                            ))
                        }
                    })
                }),
                grant_folder: Arc::new(|_, _| Box::pin(async { Err(BotError::new("not offered")) })),
                folder_committed: Some(Arc::new(move |_, _| {
                    let reads = Arc::clone(&reads);
                    Box::pin(async move {
                        reads.fetch_add(1, Ordering::SeqCst);
                        Err(BotError::new("corrupt journal"))
                    })
                })),
                changed: Arc::new(|_| {}),
                capture_decision: None,
            });
            assert_eq!(
                answer_outcome_str(bridge.answer("ada", &id, choice, authorize, None).await.unwrap()),
                "answered"
            );
            assert_eq!(waiting.await.unwrap().choice, choice);
            assert_eq!(journal_reads.load(Ordering::SeqCst), 0);
        }
    }
}

/// ts: eligible folder ${choice} with ${failure} receipt history validates live authority and remains answerable
#[tokio::test]
async fn eligible_folder_with_failure_receipt_history_validates_live_authority_and_remains_answerable() {
    for failure in ["EIO", "schema"] {
        for choice in [BotAccessChoice::Once, BotAccessChoice::NotNow, BotAccessChoice::Always] {
            let unreadable = Arc::new(AtomicBool::new(true));
            let owner_checks = Arc::new(AtomicUsize::new(0));
            let policy_checks = Arc::new(AtomicUsize::new(0));
            let target_checks = Arc::new(AtomicUsize::new(0));
            let publications = Arc::new(AtomicUsize::new(0));
            let bridge = create_bot_access_requests();
            let store = BotRunAccess::new(|| 1);
            let owner_checks_c = Arc::clone(&owner_checks);
            let mut input = ts_input();
            input.owner = Some(BotAccessOwner {
                signal: BotSignal::new(),
                deadline: aiden_bot_runtime::error::now_ms() + 60_000,
                validate: Arc::new(move || {
                    let owner_checks = Arc::clone(&owner_checks_c);
                    Box::pin(async move {
                        owner_checks.fetch_add(1, Ordering::SeqCst);
                        Ok(())
                    })
                }),
            });
            let waiting = bridge.request(input);
            let outcome = tokio::spawn(waiting);
            let id = bridge.pending(None)[0].wait_id.clone();
            let unreadable_committed = Arc::clone(&unreadable);
            let failure_s = failure.to_owned();
            let policy_checks_c = Arc::clone(&policy_checks);
            let target_checks_c = Arc::clone(&target_checks);
            let publications_c = Arc::clone(&publications);
            let authorize = create_bot_access_authorizer(BotAccessAuthorizerDeps {
                now: Arc::new(|| 1),
                audience_id: "desktop".to_owned(),
                run_access: store.clone(),
                folder_committed: Some(Arc::new(move |_, _| {
                    let unreadable = Arc::clone(&unreadable_committed);
                    let failure = failure_s.clone();
                    Box::pin(async move {
                        if !unreadable.load(Ordering::SeqCst) {
                            return Ok(false);
                        }
                        if failure == "EIO" {
                            Err(BotError::JournalRead("read failed".to_owned()))
                        } else {
                            Err(BotError::JournalRepair("schema invalid".to_owned()))
                        }
                    })
                })),
                revalidate: Arc::new(move |_, _| {
                    let policy_checks = Arc::clone(&policy_checks_c);
                    Box::pin(async move {
                        policy_checks.fetch_add(1, Ordering::SeqCst);
                        Ok(())
                    })
                }),
                resolve_target: Arc::new(move |_| {
                    let target_checks = Arc::clone(&target_checks_c);
                    Box::pin(async move {
                        target_checks.fetch_add(1, Ordering::SeqCst);
                        Ok(folder_resolution("2", BotAccessAlways::New))
                    })
                }),
                grant_folder: Arc::new(move |_, _| {
                    let publications = Arc::clone(&publications_c);
                    Box::pin(async move {
                        publications.fetch_add(1, Ordering::SeqCst);
                        Ok("rev2".to_owned())
                    })
                }),
                changed: Arc::new(|_| {}),
                capture_decision: None,
            });
            if choice == BotAccessChoice::Always {
                let error = bridge.answer("ada", &id, choice, authorize.clone(), None).await.unwrap_err();
                if failure == "EIO" {
                    assert!(error.is_journal_read(), "{}", error.message());
                } else {
                    assert!(error.is_journal_repair(), "{}", error.message());
                }
                assert_eq!(bridge.pending(None)[0].wait_id, id);
                assert_eq!(
                    owner_checks.load(Ordering::SeqCst)
                        + policy_checks.load(Ordering::SeqCst)
                        + target_checks.load(Ordering::SeqCst),
                    0
                );
                assert_eq!(publications.load(Ordering::SeqCst), 0);
                unreadable.store(false, Ordering::SeqCst);
            }
            assert_eq!(
                answer_outcome_str(bridge.answer("ada", &id, choice, authorize, None).await.unwrap()),
                "answered"
            );
            let decision = outcome.await.unwrap().unwrap();
            assert_eq!(decision.choice, choice);
            assert_eq!(decision.wait_id, id);
            assert!(owner_checks.load(Ordering::SeqCst) > 0);
            assert!(policy_checks.load(Ordering::SeqCst) > 0);
            assert!(target_checks.load(Ordering::SeqCst) > 0);
            let revision = if choice == BotAccessChoice::Always { "rev2" } else { "rev1" };
            let located = store.location("ada", &ids(&["r1"]), revision);
            assert_eq!(
                located.map(|location| location.root),
                (choice != BotAccessChoice::NotNow).then(|| std::path::PathBuf::from("/Taxes"))
            );
            assert_eq!(publications.load(Ordering::SeqCst), if choice == BotAccessChoice::Always { 1 } else { 0 });
        }
    }
}

/// ts: D: a successful Once survives failed tally settlement and a different retry tap without a second authorization
#[tokio::test]
async fn d_a_successful_once_survives_failed_tally_settlement_and_a_different_retry_tap_without_a_second_authorization()
{
    let bridge = create_bot_access_requests();
    let waiting = bridge.request(ts_input());
    let id = bridge.pending(None)[0].wait_id.clone();
    let grants = Arc::new(AtomicUsize::new(0));
    let records = Arc::new(AtomicUsize::new(0));
    let grants_c = Arc::clone(&grants);
    let authorize: AuthorizeFn = Arc::new(move |_, _| {
        let grants = Arc::clone(&grants_c);
        Box::pin(async move {
            grants.fetch_add(1, Ordering::SeqCst);
            Ok(None)
        })
    });
    let records_c = Arc::clone(&records);
    let settle: BotAccessSettle = Arc::new(move |_, _, _| {
        let records = Arc::clone(&records_c);
        Box::pin(async move {
            if records.fetch_add(1, Ordering::SeqCst) + 1 == 1 {
                Err(BotError::new("tally unavailable"))
            } else {
                Ok(Some(BotAccessAuthorizationReceipt {
                    hint: Some("Aiden note: saved".to_owned()),
                    ..Default::default()
                }))
            }
        })
    });
    let error =
        bridge.answer("ada", &id, BotAccessChoice::Once, authorize.clone(), Some(settle.clone())).await.unwrap_err();
    assert!(error.message().contains("tally unavailable"));
    assert_eq!(bridge.pending(None)[0].wait_id, id);
    assert_eq!(
        answer_outcome_str(bridge.answer("ada", &id, BotAccessChoice::NotNow, authorize, Some(settle)).await.unwrap()),
        "answered"
    );
    let decision = waiting.await.unwrap();
    assert_eq!(decision.choice, BotAccessChoice::Once);
    assert_eq!(decision.wait_id, id);
    assert_eq!(decision.hint.as_deref(), Some("Aiden note: saved"));
    assert_eq!(grants.load(Ordering::SeqCst), 1);
    assert_eq!(records.load(Ordering::SeqCst), 2);
}

/// ts: D: a failed grant permits changing the choice, and failed/stale answers never enter tally settlement
#[tokio::test]
async fn d_a_failed_grant_permits_changing_the_choice_and_failed_stale_answers_never_enter_tally_settlement() {
    let bridge = create_bot_access_requests();
    let waiting = bridge.request(ts_input());
    let id = bridge.pending(None)[0].wait_id.clone();
    let choices: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let choices_c = Arc::clone(&choices);
    let settle: BotAccessSettle = Arc::new(move |_, choice, _| {
        let choices = Arc::clone(&choices_c);
        Box::pin(async move {
            let label = match choice {
                BotAccessChoice::Once => "once",
                BotAccessChoice::Always => "always",
                BotAccessChoice::NotNow => "not_now",
            };
            choices.lock().unwrap().push(label.to_owned());
            Ok(None)
        })
    });
    let failing: AuthorizeFn = Arc::new(|_, _| Box::pin(async { Err(BotError::new("publication failed")) }));
    let error = bridge.answer("ada", &id, BotAccessChoice::Always, failing, Some(settle.clone())).await.unwrap_err();
    assert!(error.message().contains("publication failed"));
    assert_eq!(
        answer_outcome_str(
            bridge.answer("ada", &id, BotAccessChoice::NotNow, authorize_none(), Some(settle)).await.unwrap()
        ),
        "answered"
    );
    waiting.await.unwrap();
    assert_eq!(*choices.lock().unwrap(), vec!["not_now".to_owned()]);
}

/// ts: D: the real authorizer snapshots the prompt before receipt I/O
#[tokio::test]
async fn d_the_real_authorizer_snapshots_the_prompt_before_receipt_io() {
    let gate = Deferred::new();
    let started = Arc::new(AtomicBool::new(false));
    let mut card = ts_prompt("snapshot-attempt");
    card.authorization_fingerprint = Some("snapshot-fp".to_owned());
    card.owner = Some(ok_owner(60_000, BotSignal::new()));
    let run_access = BotRunAccess::new(|| 1_000);
    let gate_c = Arc::clone(&gate);
    let started_c = Arc::clone(&started);
    let authorize = create_bot_access_authorizer(BotAccessAuthorizerDeps {
        now: Arc::new(|| 1_000),
        audience_id: "desktop".to_owned(),
        run_access: run_access.clone(),
        folder_committed: Some(Arc::new(move |_, _| {
            let gate = Arc::clone(&gate_c);
            let started = Arc::clone(&started_c);
            Box::pin(async move {
                started.store(true, Ordering::SeqCst);
                gate.wait().await;
                Ok(false)
            })
        })),
        revalidate: Arc::new(|_, revision| {
            Box::pin(async move {
                assert_eq!(revision, "rev1");
                Ok(())
            })
        }),
        resolve_target: Arc::new(|folder| {
            Box::pin(async move {
                assert_eq!(folder, "/Taxes");
                Ok(folder_resolution("2", BotAccessAlways::New))
            })
        }),
        grant_folder: Arc::new(|_, _| Box::pin(async { Err(BotError::new("Once must not publish")) })),
        changed: Arc::new(|_| {}),
        capture_decision: Some(Arc::new(|captured, _| {
            assert_eq!(captured.wait_id, "snapshot-attempt");
            assert_eq!(captured.label, "Taxes");
            None
        })),
    });
    let pending = tokio::spawn(async move { authorize(card, BotAccessChoice::Once).await });
    wait_until(|| started.load(Ordering::SeqCst)).await;
    gate.release();
    pending.await.unwrap().unwrap();
    assert_eq!(
        run_access.location("ada", &ids(&["r1"]), "rev1").map(|location| location.root),
        Some(std::path::PathBuf::from("/Taxes"))
    );
    assert!(run_access.location("ada", &ids(&["other"]), "rev1").is_none());
}

// ---------------------------------------------------------------------------
// D settlement and real folder publication integration (folderD suite).
// ---------------------------------------------------------------------------

use aiden_bot_runtime::bot_access_requests::BotAccessAnswerOutcome;
use aiden_bot_runtime::bot_access_target::{BotAccessTargetDeps, resolve_bot_access_target};
use aiden_bot_runtime::bot_allow_list::BotAllowOffer;
use std::path::PathBuf;

type AfterPublish = Arc<dyn Fn() + Send + Sync>;

struct FolderD {
    dir: tempfile::TempDir,
    root: PathBuf,
    now: Arc<AtomicI64>,
    ticking: Arc<AtomicBool>,
    revision: Arc<Mutex<String>>,
    receipts_readable: Arc<AtomicBool>,
    saves: Arc<AtomicUsize>,
    fail_grant: Arc<AtomicBool>,
    after_publish: Arc<Mutex<Option<AfterPublish>>>,
    last_proof: Arc<Mutex<Option<BotAccessTallyProof>>>,
    last_card: Arc<Mutex<Option<BotAccessRequestPrompt>>>,
    rules: Arc<ToolApprovalRuleBook>,
    journal: Arc<FileBotFolderGrantJournal>,
    tallies: BotApprovalOpen,
    service: BotAllowList,
    bridge: BotAccessRequests,
    controller: BotSignal,
    run_access: BotRunAccess,
    id: String,
    d: BotAccessDecisionSettlement,
    authorizer: BotAccessAuthorizer,
    outcome: Mutex<Option<tokio::task::JoinHandle<BotResult<BotAccessDecision>>>>,
}

type BotApprovalOpen = aiden_bot_runtime::bot_approval_tallies::BotApprovalTallies;

fn journal_error(message: String) -> BotError {
    if message == BOT_FOLDER_GRANT_JOURNAL_READ_ERROR {
        BotError::JournalRead(message)
    } else if message == BOT_FOLDER_GRANT_JOURNAL_REPAIR_ERROR {
        BotError::JournalRepair(message)
    } else {
        BotError::new(message)
    }
}

impl FolderD {
    fn clock_of(&self) -> Arc<dyn Fn() -> i64 + Send + Sync> {
        let ticking = Arc::clone(&self.ticking);
        let now = Arc::clone(&self.now);
        Arc::new(move || {
            if ticking.load(Ordering::SeqCst) { now.fetch_add(1, Ordering::SeqCst) } else { now.load(Ordering::SeqCst) }
        })
    }

    fn reopen(&self) -> (BotApprovalOpen, BotAllowList) {
        let dir = self.dir.path().to_path_buf();
        let clock = self.clock_of();
        let tallies = create_bot_approval_tallies(move || dir.clone(), Some(clock));
        let rules = Arc::clone(&self.rules);
        let service = create_bot_allow_list(BotAllowListDeps {
            rules,
            folder_entries: Arc::new(|_| Box::pin(async { Ok(Vec::new()) })),
            revoke_folder: Arc::new(|_, _| Box::pin(async { Ok(false) })),
            tallies: tallies.clone(),
            approvals: Arc::new(create_bot_approvals(BotApprovalsOptions::new(|_| Ok(())))),
            bot_name: Arc::new(|_| Box::pin(async { Ok(Some("Ada".to_owned())) })),
            connection_name: Arc::new(|_| Box::pin(async { Ok(None) })),
            log: None,
        });
        (tallies, service)
    }

    fn receipts_builder(
        &self,
    ) -> Arc<
        dyn Fn(String, String) -> Pin<Box<dyn Future<Output = BotResult<Vec<BotFolderApprovalReceipt>>> + Send>>
            + Send
            + Sync,
    > {
        let journal = Arc::clone(&self.journal);
        let readable = Arc::clone(&self.receipts_readable);
        Arc::new(move |bot_id, decision_id| {
            let journal = Arc::clone(&journal);
            let readable = Arc::clone(&readable);
            Box::pin(async move {
                if !readable.load(Ordering::SeqCst) {
                    return Err(BotError::new("D journal receipt outage"));
                }
                let records = journal.list().map_err(journal_error)?;
                Ok(records
                    .into_iter()
                    .filter_map(|record| {
                        let context = record.input.approval_tally.clone()?;
                        (record.state == "committed"
                            && record.input.bot_id == bot_id
                            && record.input.operation_id == decision_id)
                            .then(|| BotFolderApprovalReceipt {
                                bot_id: bot_id.clone(),
                                decision_id: decision_id.clone(),
                                path: record.input.folder_path,
                                authorization_fingerprint: context.authorization_fingerprint,
                                offered: context.offered,
                                decided_at: context.decided_at,
                                answer: "always".to_owned(),
                                source: BotApprovalSource::Person,
                            })
                    })
                    .collect())
            })
        })
    }

    fn make_d(&self) -> BotAccessDecisionSettlement {
        let (_, service) = self.reopen();
        BotAccessDecisionSettlement::new(BotAccessDecisionSettlementDeps {
            now: self.clock_of(),
            allow_list: service,
            receipts: self.receipts_builder(),
        })
    }

    fn settle_fn(&self) -> BotAccessSettle {
        let d = self.d.clone();
        Arc::new(move |card, choice, receipt| {
            let d = d.clone();
            Box::pin(async move { d.settle(card, choice, receipt).await })
        })
    }

    fn answer_with(
        &self,
        choice: BotAccessChoice,
        settle: BotAccessSettle,
    ) -> Pin<Box<dyn Future<Output = BotResult<BotAccessAnswerOutcome>> + Send>> {
        let bridge = self.bridge.clone();
        let id = self.id.clone();
        let d = self.d.clone();
        let inner = Arc::clone(&self.authorizer);
        let authorize: AuthorizeFn = Arc::new(move |card, actual| {
            let d = d.clone();
            let inner = Arc::clone(&inner);
            Box::pin(async move { d.authorize(card, actual, inner).await })
        });
        Box::pin(async move { bridge.answer("ada", &id, choice, authorize, Some(settle)).await })
    }

    fn answer(
        &self,
        choice: BotAccessChoice,
    ) -> Pin<Box<dyn Future<Output = BotResult<BotAccessAnswerOutcome>> + Send>> {
        self.answer_with(choice, self.settle_fn())
    }

    fn tick(&self) {
        self.ticking.store(true, Ordering::SeqCst);
    }

    fn advance(&self, ms: i64) {
        self.now.fetch_add(ms, Ordering::SeqCst);
    }

    fn readable(&self, value: bool) {
        self.receipts_readable.store(value, Ordering::SeqCst);
    }

    fn set_revision(&self, value: &str) {
        *self.revision.lock().unwrap() = value.to_owned();
    }

    fn fail_grant(&self, value: bool) {
        self.fail_grant.store(value, Ordering::SeqCst);
    }

    fn after_publish(&self, callback: impl Fn() + Send + Sync + 'static) {
        *self.after_publish.lock().unwrap() = Some(Arc::new(callback));
    }

    fn proof(&self) -> Option<BotAccessTallyProof> {
        self.last_proof.lock().unwrap().clone()
    }

    fn card(&self) -> Option<BotAccessRequestPrompt> {
        self.last_card.lock().unwrap().clone()
    }

    async fn outcome(&self) -> BotResult<BotAccessDecision> {
        let handle = self.outcome.lock().unwrap().take().expect("outcome task");
        handle.await.unwrap()
    }

    fn saves(&self) -> usize {
        self.saves.load(Ordering::SeqCst)
    }
}

async fn folder_d(real_folder_name: Option<&str>) -> FolderD {
    let real_folder = real_folder_name.is_some();
    let dir = tempfile::tempdir().unwrap();
    let target_deps = BotAccessTargetDeps::new(
        {
            let dir = dir.path().to_path_buf();
            move || dir.clone()
        },
        Vec::new,
        || Ok(Vec::new()),
    );
    let mut target = BotAccessResolution::Folder {
        root: PathBuf::from("/Taxes"),
        label: "Taxes".to_owned(),
        place: "/Taxes".to_owned(),
        device: "1".to_owned(),
        inode: "2".to_owned(),
        always: BotAccessAlways::New,
        inventory_revision: None,
    };
    if let Some(name) = real_folder_name {
        let requested = dir.path().join(name);
        std::fs::create_dir(&requested).unwrap();
        let resolved = resolve_bot_access_target(&requested.to_string_lossy(), &target_deps).await.unwrap();
        assert!(matches!(resolved, BotAccessResolution::Folder { .. }));
        target = resolved;
    }
    let (root, label, place, device, inode, inventory_revision) = match &target {
        BotAccessResolution::Folder { root, label, place, device, inode, inventory_revision, .. } => {
            (root.clone(), label.clone(), place.clone(), device.clone(), inode.clone(), inventory_revision.clone())
        }
        other => panic!("unexpected target {other:?}"),
    };
    let now = Arc::new(AtomicI64::new(1_000));
    let ticking = Arc::new(AtomicBool::new(false));
    let revision = Arc::new(Mutex::new("rev1".to_owned()));
    let receipts_readable = Arc::new(AtomicBool::new(true));
    let saves = Arc::new(AtomicUsize::new(0));
    let fail_grant = Arc::new(AtomicBool::new(false));
    let after_publish: Arc<Mutex<Option<AfterPublish>>> = Arc::new(Mutex::new(None));
    let last_proof: Arc<Mutex<Option<BotAccessTallyProof>>> = Arc::new(Mutex::new(None));
    let last_card: Arc<Mutex<Option<BotAccessRequestPrompt>>> = Arc::new(Mutex::new(None));
    let rules = Arc::new(ToolApprovalRuleBook::new(
        Arc::new(MemoryRulesStore::new(empty_tool_approval_rules_document())),
        None,
        None,
        Some(Arc::new(|_| true)),
    ));
    let journal = Arc::new(FileBotFolderGrantJournal::new(dir.path().to_path_buf()));
    let clock = {
        let ticking = Arc::clone(&ticking);
        let now = Arc::clone(&now);
        Arc::new(move || {
            if ticking.load(Ordering::SeqCst) { now.fetch_add(1, Ordering::SeqCst) } else { now.load(Ordering::SeqCst) }
        })
    };
    let tallies = create_bot_approval_tallies(
        {
            let dir_path = dir.path().to_path_buf();
            move || dir_path.clone()
        },
        Some(clock.clone()),
    );
    let service = create_bot_allow_list(BotAllowListDeps {
        rules: Arc::clone(&rules),
        folder_entries: Arc::new(|_| Box::pin(async { Ok(Vec::new()) })),
        revoke_folder: Arc::new(|_, _| Box::pin(async { Ok(false) })),
        tallies: tallies.clone(),
        approvals: Arc::new(create_bot_approvals(BotApprovalsOptions::new(|_| Ok(())))),
        bot_name: Arc::new(|_| Box::pin(async { Ok(Some("Ada".to_owned())) })),
        connection_name: Arc::new(|_| Box::pin(async { Ok(None) })),
        log: None,
    });
    let bridge = create_bot_access_requests();
    let controller = BotSignal::new();
    let run_access = BotRunAccess::new({
        let now = Arc::clone(&now);
        move || now.load(Ordering::SeqCst)
    });
    let mut input = ts_input();
    input.label = label;
    input.place = Some(place);
    input.grant = Some(aiden_bot_runtime::bot_access_requests::BotAccessGrant {
        folder_path: root.to_string_lossy().into_owned(),
        root_id: None,
    });
    input.authorization.root = root.to_string_lossy().into_owned();
    input.authorization.identity = Some(aiden_bots::plans::model::AccessIdentity { device, inode });
    input.authorization.inventory_revision = inventory_revision;
    input.approval_count = Some(3);
    input.signal = Some(controller.clone());
    input.owner = Some(ok_owner(aiden_bot_runtime::error::now_ms() + 60_000, controller.clone()));
    let waiting = bridge.request(input);
    let outcome = tokio::spawn(waiting);
    let id = bridge.pending(None)[0].wait_id.clone();
    let target_deps_arc = Arc::new(target_deps);
    let (d, capture) = {
        let dir_path = dir.path().to_path_buf();
        let rules_c = Arc::clone(&rules);
        let clock_c = Arc::clone(&clock);
        let journal_r = Arc::clone(&journal);
        let readable_r = Arc::clone(&receipts_readable);
        let tallies_d = create_bot_approval_tallies(move || dir_path.clone(), Some(clock_c.clone()));
        let rules_t = Arc::clone(&rules_c);
        let service_d = create_bot_allow_list(BotAllowListDeps {
            rules: rules_t,
            folder_entries: Arc::new(|_| Box::pin(async { Ok(Vec::new()) })),
            revoke_folder: Arc::new(|_, _| Box::pin(async { Ok(false) })),
            tallies: tallies_d,
            approvals: Arc::new(create_bot_approvals(BotApprovalsOptions::new(|_| Ok(())))),
            bot_name: Arc::new(|_| Box::pin(async { Ok(Some("Ada".to_owned())) })),
            connection_name: Arc::new(|_| Box::pin(async { Ok(None) })),
            log: None,
        });
        let receipts: aiden_bot_runtime::bot_access_authorization::BotAccessDecisionReceipts =
            Arc::new(move |bot_id, decision_id| {
                let journal = Arc::clone(&journal_r);
                let readable = Arc::clone(&readable_r);
                Box::pin(async move {
                    if !readable.load(Ordering::SeqCst) {
                        return Err(BotError::new("D journal receipt outage"));
                    }
                    let records = journal.list().map_err(journal_error)?;
                    Ok(records
                        .into_iter()
                        .filter_map(|record| {
                            let context = record.input.approval_tally.clone()?;
                            (record.state == "committed"
                                && record.input.bot_id == bot_id
                                && record.input.operation_id == decision_id)
                                .then(|| BotFolderApprovalReceipt {
                                    bot_id: bot_id.clone(),
                                    decision_id: decision_id.clone(),
                                    path: record.input.folder_path,
                                    authorization_fingerprint: context.authorization_fingerprint,
                                    offered: context.offered,
                                    decided_at: context.decided_at,
                                    answer: "always".to_owned(),
                                    source: BotApprovalSource::Person,
                                })
                        })
                        .collect())
                })
            });
        let settlement = BotAccessDecisionSettlement::new(BotAccessDecisionSettlementDeps {
            now: clock_c.clone(),
            allow_list: service_d,
            receipts,
        });
        let d_capture = settlement.clone();
        let last_proof_c = Arc::clone(&last_proof);
        let last_card_c = Arc::clone(&last_card);
        let capture = Arc::new(move |card: &BotAccessRequestPrompt, choice: BotAccessChoice| {
            *last_card_c.lock().unwrap() = Some(card.clone());
            let proof = d_capture.capture_decision(card, choice);
            *last_proof_c.lock().unwrap() = proof.clone();
            proof
        });
        (settlement, capture)
    };
    let authorizer = {
        let revision_revalidate = Arc::clone(&revision);
        let target_deps_arc = Arc::clone(&target_deps_arc);
        let target_c = target.clone();
        let journal_grant = Arc::clone(&journal);
        let saves_grant = Arc::clone(&saves);
        let fail_grant_g = Arc::clone(&fail_grant);
        let revision_grant = Arc::clone(&revision);
        let after_grant = Arc::clone(&after_publish);
        let journal_for_closed = Arc::clone(&journal);
        let folder_committed: aiden_bot_runtime::bot_access_authorization::BotAccessFolderCommitted =
            Arc::new(move |bot_id, operation_id| {
                let journal = Arc::clone(&journal_for_closed);
                Box::pin(async move {
                    let records = journal.list().map_err(journal_error)?;
                    Ok(records.iter().any(|record| {
                        record.state == "committed"
                            && record.input.bot_id == bot_id
                            && record.input.operation_id == operation_id
                    }))
                })
            });
        create_bot_access_authorizer(BotAccessAuthorizerDeps {
            now: clock.clone(),
            audience_id: "desktop:local".to_owned(),
            run_access: run_access.clone(),
            capture_decision: Some(capture),
            revalidate: Arc::new(move |_, expected| {
                let revision = Arc::clone(&revision_revalidate);
                Box::pin(async move {
                    if *revision.lock().unwrap() != expected { Err(stale_error("policy changed")) } else { Ok(()) }
                })
            }),
            resolve_target: Arc::new(
                move |requested| -> Pin<Box<dyn Future<Output = BotResult<BotAccessResolution>> + Send>> {
                    let target_c = target_c.clone();
                    if !real_folder {
                        return Box::pin(async move { Ok(target_c) });
                    }
                    let deps = Arc::clone(&target_deps_arc);
                    Box::pin(async move { resolve_bot_access_target(&requested, &deps).await })
                },
            ),
            grant_folder: Arc::new(move |input, owner| {
                let journal = Arc::clone(&journal_grant);
                let saves = Arc::clone(&saves_grant);
                let fail = Arc::clone(&fail_grant_g);
                let revision = Arc::clone(&revision_grant);
                let after = Arc::clone(&after_grant);
                Box::pin(async move {
                    owner()?;
                    if fail.load(Ordering::SeqCst) {
                        return Err(BotError::new("grant failed before publication"));
                    }
                    saves.fetch_add(1, Ordering::SeqCst);
                    journal
                        .put(BotFolderGrantRecord {
                            input: input.clone(),
                            root_id: "taxes".to_owned(),
                            owns_root: true,
                            state: "pending".to_owned(),
                            option_id: None,
                            result_revision: None,
                        })
                        .map_err(BotError::new)?;
                    *revision.lock().unwrap() = "rev2".to_owned();
                    let result_revision = revision.lock().unwrap().clone();
                    journal
                        .put(BotFolderGrantRecord {
                            input,
                            root_id: "taxes".to_owned(),
                            owns_root: true,
                            state: "committed".to_owned(),
                            option_id: Some("option".to_owned()),
                            result_revision: Some(result_revision.clone()),
                        })
                        .map_err(BotError::new)?;
                    let callback = after.lock().unwrap().clone();
                    if let Some(callback) = callback {
                        callback();
                    }
                    Ok(result_revision)
                })
            }),
            folder_committed: Some(folder_committed),
            changed: Arc::new(|_| {}),
        })
    };
    FolderD {
        dir,
        root,
        now,
        ticking,
        revision,
        receipts_readable,
        saves,
        fail_grant,
        after_publish,
        last_proof,
        last_card,
        rules,
        journal,
        tallies,
        service,
        bridge,
        controller,
        run_access,
        id,
        d,
        authorizer,
        outcome: Mutex::new(Some(outcome)),
    }
}

/// ts: D: real authorizer with an advancing clock assigns the fourth Once hint once weekly and replays it immutably
#[tokio::test]
async fn d_real_authorizer_with_an_advancing_clock_assigns_the_fourth_once_hint_once_weekly_and_replays_it_immutably() {
    let f = folder_d(None).await;
    for index in 0..3 {
        f.service
            .settle_folder(BotFolderApprovalInput {
                bot_id: "ada".to_owned(),
                path: "/Taxes".to_owned(),
                decision_id: format!("seed-{index}"),
                authorization_fingerprint: format!("seed-fp-{index}"),
                source: BotApprovalSource::Person,
                answer: FolderAnswer::Once,
                offered: false,
                decided_at: None,
                label: None,
                origin: None,
            })
            .await
            .unwrap();
    }
    assert_eq!(f.service.folder_offer("ada", "/Taxes").await, Some(BotAllowOffer { count: 3 }));
    f.tick();
    assert_eq!(answer_outcome_str(f.answer(BotAccessChoice::Once).await.unwrap()), "answered");
    let result = f.outcome().await.unwrap();
    let hint = result.hint.clone().expect("hint");
    assert!(hint.contains("“Taxes” 4 times"), "{hint}");
    assert_eq!(f.saves(), 0);
    assert_eq!(f.run_access.location("ada", &ids(&["r1"]), "rev1").map(|location| location.root), Some(f.root.clone()));
    let mut card = f.card().unwrap();
    let proof = f.proof().unwrap();
    card.label = "Changed folder label".to_owned();
    card.approval_count = None;
    let replay = f
        .make_d()
        .settle(
            card,
            BotAccessChoice::Once,
            Some(BotAccessAuthorizationReceipt { tally: Some(proof), ..Default::default() }),
        )
        .await
        .unwrap();
    assert_eq!(replay.and_then(|receipt| receipt.hint), result.hint);
    f.advance(6 * 86_400_000);
    let input = BotFolderApprovalInput {
        bot_id: "ada".to_owned(),
        path: "/Taxes".to_owned(),
        decision_id: String::new(),
        authorization_fingerprint: String::new(),
        source: BotApprovalSource::Person,
        answer: FolderAnswer::Once,
        offered: true,
        decided_at: None,
        label: None,
        origin: None,
    };
    let mut day6 = input.clone();
    day6.decision_id = "day6".to_owned();
    day6.authorization_fingerprint = "day6-fp".to_owned();
    assert_eq!(f.service.settle_folder(day6).await.unwrap().hint, None);
    f.advance(86_400_000);
    let mut day7 = input;
    day7.decision_id = "day7".to_owned();
    day7.authorization_fingerprint = "day7-fp".to_owned();
    let hint = f.service.settle_folder(day7).await.unwrap().hint.expect("hint");
    assert!(hint.contains("6 times"), "{hint}");
}

/// ts: D: historical folder recovery at the current timestamp never creates a hint or resets later history
#[tokio::test]
async fn d_historical_folder_recovery_at_the_current_timestamp_never_creates_a_hint_or_resets_later_history() {
    let f = folder_d(None).await;
    let base = |decision_id: &str, fp: &str, answer: FolderAnswer, decided_at: i64| BotFolderApprovalInput {
        bot_id: "ada".to_owned(),
        path: "/Taxes".to_owned(),
        decision_id: decision_id.to_owned(),
        authorization_fingerprint: fp.to_owned(),
        source: BotApprovalSource::Person,
        answer,
        offered: true,
        decided_at: Some(decided_at),
        label: None,
        origin: None,
    };
    for index in 0..3 {
        f.service
            .settle_folder(base(&format!("seed-{index}"), &format!("seed-fp-{index}"), FolderAnswer::Once, 1_000))
            .await
            .unwrap();
    }
    let mut historical = base("historical", "historical-fp", FolderAnswer::Once, 1_000);
    historical.origin = Some(BotApprovalOrigin::Historical);
    assert_eq!(f.service.settle_folder(historical.clone()).await.unwrap().hint, None);
    f.advance(100);
    let mut later = base("later-deny", "later-fp", FolderAnswer::NotNow, 1_100);
    later.source = BotApprovalSource::Person;
    f.service.settle_folder(later).await.unwrap();
    f.service
        .reconcile(
            "ada",
            vec![BotFolderApprovalReceipt {
                bot_id: "ada".to_owned(),
                decision_id: "old-always".to_owned(),
                path: "/Taxes".to_owned(),
                authorization_fingerprint: "always-fp".to_owned(),
                offered: true,
                decided_at: 1_000,
                answer: "always".to_owned(),
                source: BotApprovalSource::Person,
            }],
        )
        .await
        .unwrap();
    assert_eq!(f.service.folder_offer("ada", "/Taxes").await, None);
    assert_eq!(f.service.settle_folder(historical).await.unwrap().hint, None);
}

/// ts: D: a real published folder receipt survives a tally outage and an incoming ${incoming} recovers only Always
#[tokio::test]
async fn d_a_real_published_folder_receipt_survives_a_tally_outage_and_an_incoming_choice_recovers_only_always() {
    for incoming in [BotAccessChoice::Once, BotAccessChoice::Always, BotAccessChoice::NotNow] {
        let f = folder_d(None).await;
        let readable = Arc::clone(&f.receipts_readable);
        f.after_publish(move || readable.store(false, Ordering::SeqCst));
        let error = f.answer(BotAccessChoice::Always).await.unwrap_err();
        assert!(error.message().contains("receipt outage"), "{}", error.message());
        assert_eq!(f.bridge.pending(None).len(), 1);
        let records = f.journal.list().unwrap();
        let record = &records[0];
        let context = record.input.approval_tally.as_ref().expect("approval tally");
        assert_eq!(context.authorization_fingerprint.len(), 64);
        assert!(context.authorization_fingerprint.bytes().all(|byte| byte.is_ascii_hexdigit()));
        f.readable(true);
        f.set_revision("removed");
        assert_eq!(answer_outcome_str(f.answer(incoming).await.unwrap()), "saved_for_future");
        let decision = f.outcome().await.unwrap();
        assert_eq!(decision.choice, BotAccessChoice::Always);
        let stored =
            f.tallies.decision("ada", &f.id, &context.authorization_fingerprint).await.unwrap().expect("decision");
        assert_eq!(stored.answer, BotApprovalAnswer::AllowAlways);
        assert_eq!(f.saves(), 1);
        assert!(f.run_access.location("ada", &ids(&["r1"]), "removed").is_none());
    }
}

/// ts: D: owner abort after publication with no prompt is recovered from the original journal once after reopen
#[tokio::test]
async fn d_owner_abort_after_publication_with_no_prompt_is_recovered_from_the_original_journal_once_after_reopen() {
    let f = folder_d(None).await;
    let readable = Arc::clone(&f.receipts_readable);
    let controller = f.controller.clone();
    f.after_publish(move || {
        readable.store(false, Ordering::SeqCst);
        controller.abort("stop");
    });
    let error = f.answer(BotAccessChoice::Always).await.unwrap_err();
    assert!(error.message().contains("receipt outage"), "{}", error.message());
    let outcome_error = f.outcome().await.unwrap_err();
    assert!(outcome_error.message().contains("stop"), "{}", outcome_error.message());
    assert!(f.bridge.pending(None).is_empty());
    let records = f.journal.list().unwrap();
    let proof = records[0].input.approval_tally.clone().expect("tally");
    f.readable(true);
    f.advance(100);
    f.set_revision("removed");
    f.service
        .settle_folder(BotFolderApprovalInput {
            bot_id: "ada".to_owned(),
            path: "/Taxes".to_owned(),
            decision_id: "later-deny".to_owned(),
            authorization_fingerprint: "later-proof".to_owned(),
            source: BotApprovalSource::Person,
            answer: FolderAnswer::NotNow,
            offered: false,
            decided_at: None,
            label: None,
            origin: None,
        })
        .await
        .unwrap();
    let reopened = f.make_d();
    assert!(reopened.reconcile_absent("ada", &f.id).await.unwrap());
    assert!(reopened.reconcile_absent("ada", &f.id).await.unwrap());
    let stored = f.tallies.decision("ada", &f.id, &proof.authorization_fingerprint).await.unwrap().expect("decision");
    assert_eq!(stored.answer, BotApprovalAnswer::AllowAlways);
    let later = f.tallies.decision("ada", "later-deny", "later-proof").await.unwrap().expect("later");
    assert_eq!(later.answer, BotApprovalAnswer::Deny);
    assert_eq!(f.service.folder_offer("ada", "/Taxes").await, None);
    assert_eq!(f.saves(), 1);
    assert!(f.run_access.location("ada", &ids(&["r1"]), "removed").is_none());
}

/// ts: D: real Once tally commit then acknowledgement failure cannot recount or authorize a Not now retry
#[tokio::test]
async fn d_real_once_tally_commit_then_acknowledgement_failure_cannot_recount_or_authorize_a_not_now_retry() {
    let f = folder_d(None).await;
    let d = f.d.clone();
    let attempts = Arc::new(AtomicUsize::new(0));
    let settle: BotAccessSettle = Arc::new(move |card, choice, receipt| {
        let d = d.clone();
        let attempts = Arc::clone(&attempts);
        Box::pin(async move {
            let result = d.settle(card, choice, receipt).await;
            if attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                return Err(BotError::new("tally acknowledgement lost"));
            }
            result
        })
    });
    let error = f.answer_with(BotAccessChoice::Once, settle.clone()).await.unwrap_err();
    assert!(error.message().contains("acknowledgement lost"), "{}", error.message());
    f.advance(1_000);
    assert_eq!(answer_outcome_str(f.answer_with(BotAccessChoice::NotNow, settle).await.unwrap()), "answered");
    let decision = f.outcome().await.unwrap();
    assert_eq!(decision.choice, BotAccessChoice::Once);
    assert_eq!(f.saves(), 0);
    let proof = f.proof().unwrap();
    let stored = f.tallies.decision("ada", &f.id, &proof.authorization_fingerprint).await.unwrap().expect("decision");
    assert_eq!(stored.id, f.id);
    assert_eq!(stored.authorization_fingerprint, proof.authorization_fingerprint);
    assert_eq!(stored.answer, BotApprovalAnswer::Allow);
    assert_eq!(stored.source, BotApprovalSource::Person);
    assert!(f.journal.list().unwrap().is_empty(), "Once never manufactures a folder publication receipt");
    assert_eq!(f.service.folder_offer("ada", "/Taxes").await, None);
}

/// ts: D: a failed real Always grant permits Once on the same wait, counting only that successful choice
#[tokio::test]
async fn d_a_failed_real_always_grant_permits_once_on_the_same_wait_counting_only_that_successful_choice() {
    let f = folder_d(None).await;
    f.fail_grant(true);
    let error = f.answer(BotAccessChoice::Always).await.unwrap_err();
    assert!(error.message().contains("before publication"), "{}", error.message());
    f.fail_grant(false);
    f.advance(1_000);
    assert_eq!(answer_outcome_str(f.answer(BotAccessChoice::Once).await.unwrap()), "answered");
    let decision = f.outcome().await.unwrap();
    assert_eq!(decision.choice, BotAccessChoice::Once);
    assert_eq!(f.saves(), 0);
    assert!(f.journal.list().unwrap().is_empty());
    let proof = f.proof().unwrap();
    let stored = f.tallies.decision("ada", &f.id, &proof.authorization_fingerprint).await.unwrap().expect("decision");
    assert_eq!(stored.answer, BotApprovalAnswer::Allow);
}

/// ts: D: a legacy committed folder receipt acknowledges Always without inventing a D decision or alias
#[tokio::test]
async fn d_a_legacy_committed_folder_receipt_acknowledges_always_without_inventing_a_d_decision_or_alias() {
    let f = folder_d(None).await;
    f.journal
        .put(BotFolderGrantRecord {
            input: BotFolderGrantInput {
                audience_id: "desktop:local".to_owned(),
                bot_id: "ada".to_owned(),
                folder_path: "/Taxes".to_owned(),
                root_id: None,
                expected_revision: "old".to_owned(),
                expected_inventory_revision: None,
                expected_identity: FolderIdentity { device: "1".to_owned(), inode: "2".to_owned() },
                operation_id: f.id.clone(),
                approval_tally: None,
            },
            root_id: "legacy-root".to_owned(),
            owns_root: true,
            state: "committed".to_owned(),
            option_id: Some("legacy-option".to_owned()),
            result_revision: Some("old-publication".to_owned()),
        })
        .unwrap();
    f.set_revision("removed");
    assert_eq!(answer_outcome_str(f.answer(BotAccessChoice::NotNow).await.unwrap()), "saved_for_future");
    let decision = f.outcome().await.unwrap();
    assert_eq!(decision.choice, BotAccessChoice::Always);
    let records = f.journal.list().unwrap();
    assert!(records[0].input.approval_tally.is_none());
    assert!(!f.d.reconcile_absent("ada", &f.id).await.unwrap());
    assert!(f.tallies.pending_publications("ada").await.unwrap().is_empty());
    assert_eq!(f.saves(), 0);
}

/// ts: D: ${choice} settles a real folder with ${name} in its name
#[tokio::test]
async fn d_choice_settles_a_real_folder_with_name_in_its_name() {
    for (folder_name, name) in [("tab\tfolder", "tab"), ("line\nfolder", "newline"), ("del\u{7f}folder", "DEL")] {
        for choice in [BotAccessChoice::NotNow, BotAccessChoice::Once, BotAccessChoice::Always] {
            let f = folder_d(Some(folder_name)).await;
            assert_eq!(answer_outcome_str(f.answer(choice).await.unwrap()), "answered", "{name} {choice:?}");
            let decision = f.outcome().await.unwrap();
            assert_eq!(decision.choice, choice);
            assert!(f.bridge.pending(None).is_empty());
            assert_eq!(f.saves(), if choice == BotAccessChoice::Always { 1 } else { 0 });
            let revision = if choice == BotAccessChoice::Always { "rev2" } else { "rev1" };
            let located = f.run_access.location("ada", &ids(&["r1"]), revision);
            assert_eq!(
                located.map(|location| location.root),
                (choice != BotAccessChoice::NotNow).then(|| f.root.clone())
            );
            let reopened = create_bot_approval_tallies(
                {
                    let dir_path = f.dir.path().to_path_buf();
                    move || dir_path.clone()
                },
                Some(Arc::new(|| 1_000)),
            );
            let proof = f.proof().unwrap();
            let stored =
                reopened.decision("ada", &f.id, &proof.authorization_fingerprint).await.unwrap().expect("decision");
            assert_eq!(
                stored.answer,
                match choice {
                    BotAccessChoice::Once => BotApprovalAnswer::Allow,
                    BotAccessChoice::Always => BotApprovalAnswer::AllowAlways,
                    BotAccessChoice::NotNow => BotApprovalAnswer::Deny,
                }
            );
            let _ = &f.tallies;
            let _ = &f.rules;
        }
    }
}
