//! port-of: main/services/bot-runtime/bot-approvals.test.ts

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_bot_runtime::bot_approval_tallies::{
    BOT_APPROVAL_TALLIES_FILE, BotApprovalAnswer, BotApprovalDecision, BotApprovalSource, create_bot_approval_tallies,
};
use aiden_bot_runtime::bot_approvals::{
    BotAllowListRelease, BotApprovalAllowList, BotApprovalDecisionLookup, BotApprovalOffer, BotApprovalRequest,
    BotApprovals, BotApprovalsOptions, PrepareAllowListRelease, create_bot_approvals, public_bot_approval_prompt,
};
use aiden_bot_runtime::error::{BotError, BotResult, BotSignal};
use aiden_bots::issues::store::bot_session_directory;
use aiden_shared::tool_approval_scope::BotApprovalRuleTarget;
use tokio::sync::{Notify, oneshot};

fn target() -> BotApprovalRuleTarget {
    BotApprovalRuleTarget::Connection { server_id: "calendar".to_owned(), tool: "create_event".to_owned() }
}

fn request(wait_id: &str) -> BotApprovalRequest {
    BotApprovalRequest::new(
        "bot-1",
        wait_id,
        "provider-duplicate",
        "calendar__create_event",
        "Create event",
        &format!("fp-{wait_id}"),
    )
}

fn remembered_request(wait_id: &str) -> BotApprovalRequest {
    let mut input = request(wait_id);
    input.allow_list = Some(BotApprovalAllowList {
        target: target(),
        requirements_fingerprint: "requirements".to_owned(),
        consent_revision: "consent".to_owned(),
    });
    input
}

fn grant() -> BotAllowListRelease {
    BotAllowListRelease {
        target: target(),
        rule_id: "rule1".to_owned(),
        consent_revision: "published-generation".to_owned(),
    }
}

fn decision(id: &str, fp: &str, answer: BotApprovalAnswer, source: BotApprovalSource) -> BotApprovalDecision {
    BotApprovalDecision { id: id.to_owned(), authorization_fingerprint: fp.to_owned(), answer, source }
}

async fn wait_for(mut predicate: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !predicate() {
        if tokio::time::Instant::now() > deadline {
            panic!("Timed out waiting for condition");
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn assert_error_contains<T: std::fmt::Debug>(result: BotResult<T>, needle: &str) {
    match result {
        Ok(value) => panic!("expected error containing {needle:?}, got Ok({value:?})"),
        Err(error) => assert!(
            error.message().to_lowercase().contains(&needle.to_lowercase()),
            "expected {needle:?} in {:?}",
            error.message()
        ),
    }
}

/// ts: bridge: Always is honored only when offered (${offered})
#[tokio::test]
async fn bridge_always_is_honored_only_when_offered() {
    for offered in [true, false] {
        let bridge = create_bot_approvals(BotApprovalsOptions::new(|_| Ok(())));
        let mut input = request("w1");
        if offered {
            input.always = Some(BotApprovalOffer { key: "k".to_owned(), count: 3 });
        }
        let pending = bridge.request(input);
        assert_eq!(bridge.pending(None)[0].always.as_ref().map(|offer| offer.count), offered.then_some(3));
        assert!(bridge.decide("w1", "allow", Some("always"), None));
        let decision = pending.await.unwrap();
        assert_eq!(decision.id, "w1");
        assert_eq!(decision.authorization_fingerprint, "fp-w1");
        assert_eq!(decision.answer, if offered { BotApprovalAnswer::AllowAlways } else { BotApprovalAnswer::Allow });
        assert_eq!(decision.source, BotApprovalSource::Person);
        assert!(bridge.pending(None).is_empty());
    }
}

/// ts: bridge: deny ignores scope, and expiry remains host provenance
#[tokio::test]
async fn bridge_deny_ignores_scope_and_expiry_remains_host_provenance() {
    let bridge = create_bot_approvals(BotApprovalsOptions::new(|_| Ok(())));
    let mut input = request("w1");
    input.always = Some(BotApprovalOffer { key: "k".to_owned(), count: 3 });
    let denied = bridge.request(input);
    assert!(bridge.decide("w1", "deny", Some("always"), Some(BotApprovalSource::Expiry)));
    let decision = denied.await.unwrap();
    assert_eq!(decision.answer, BotApprovalAnswer::Deny);
    assert_eq!(decision.source, BotApprovalSource::Expiry);
}

/// ts: bridge: duplicated provider IDs cannot exchange scopes across attempts
#[tokio::test]
async fn bridge_duplicated_provider_ids_cannot_exchange_scopes_across_attempts() {
    let bridge = create_bot_approvals(BotApprovalsOptions::new(|_| Ok(())));
    let mut one_input = request("one");
    one_input.always = Some(BotApprovalOffer { key: "k".to_owned(), count: 3 });
    let one = bridge.request(one_input);
    let two = bridge.request(request("two"));
    assert!(bridge.decide("one", "allow", Some("always"), None));
    assert!(bridge.decide("two", "allow", None, None));
    assert_eq!(two.await.unwrap().answer, BotApprovalAnswer::Allow);
    assert_eq!(one.await.unwrap().answer, BotApprovalAnswer::AllowAlways);
}

/// ts: bridge: exact durable lookup replays without a card, but validates the live owner first
#[tokio::test]
async fn bridge_exact_durable_lookup_replays_without_a_card_but_validates_the_live_owner_first() {
    let published = Arc::new(AtomicUsize::new(0));
    let lookups = Arc::new(AtomicUsize::new(0));
    let current = Arc::new(AtomicBool::new(true));
    let saved = decision("w1", "fp-w1", BotApprovalAnswer::Allow, BotApprovalSource::Person);
    let published_for = Arc::clone(&published);
    let lookups_for = Arc::clone(&lookups);
    let saved_for = saved.clone();
    let lookup: BotApprovalDecisionLookup = Arc::new(move |_, _, _| {
        lookups_for.fetch_add(1, Ordering::SeqCst);
        let saved = saved_for.clone();
        Box::pin(async move { Ok(Some(saved)) })
    });
    let bridge = create_bot_approvals(
        BotApprovalsOptions::new(move |_| {
            published_for.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
        .with_lookup_decision(lookup),
    );
    let mut input = remembered_request("w1");
    let current_for = Arc::clone(&current);
    input.assert_current = Some(Arc::new(move || {
        let current = Arc::clone(&current_for);
        Box::pin(async move {
            if !current.load(Ordering::SeqCst) {
                return Err(BotError::new("delivery expired"));
            }
            Ok(())
        })
    }));
    assert_eq!(bridge.request(input.clone()).await.unwrap(), saved);
    current.store(false, Ordering::SeqCst);
    assert_error_contains(bridge.request(input).await, "delivery expired");
    assert_eq!(lookups.load(Ordering::SeqCst), 1);
    assert_eq!(published.load(Ordering::SeqCst), 0);
}

/// ts: bridge: a mismatched saved decision cannot satisfy another fingerprint
#[tokio::test]
async fn bridge_a_mismatched_saved_decision_cannot_satisfy_another_fingerprint() {
    let lookup: BotApprovalDecisionLookup = Arc::new(|_, _, _| {
        Box::pin(async { Ok(Some(decision("w1", "old", BotApprovalAnswer::Allow, BotApprovalSource::Person))) })
    });
    let bridge = create_bot_approvals(BotApprovalsOptions::new(|_| Ok(())).with_lookup_decision(lookup));
    let error = bridge.request(remembered_request("w1")).await.unwrap_err();
    let text = error.message().to_lowercase();
    assert!(text.contains("identity") || text.contains("fingerprint"), "{text}");
}

/// ts: bridge: eligible old cards without an offer release under a new automatic pair
#[tokio::test]
async fn bridge_eligible_old_cards_without_an_offer_release_under_a_new_automatic_pair() {
    let bridge = create_bot_approvals(BotApprovalsOptions::new(|_| Ok(())));
    let replacement = decision("automatic-new", "new-fp", BotApprovalAnswer::Allow, BotApprovalSource::AllowList);
    let prepared = Arc::new(AtomicUsize::new(0));
    let prepared_for = Arc::clone(&prepared);
    let replacement_for = replacement.clone();
    let prepare: PrepareAllowListRelease = Arc::new(move |supplied| {
        assert_eq!(supplied, grant());
        prepared_for.fetch_add(1, Ordering::SeqCst);
        let replacement = replacement_for.clone();
        Box::pin(async move { Ok(Some(replacement)) })
    });
    let mut input = request("w1");
    input.allow_list = Some(BotApprovalAllowList {
        target: target(),
        requirements_fingerprint: "requirements".to_owned(),
        consent_revision: "old".to_owned(),
    });
    input.prepare_allow_list_release = Some(prepare);
    let pending = bridge.request(input);
    let published = bridge.pending(None)[0].clone();
    assert_eq!(published.always, None);
    let public_prompt = public_bot_approval_prompt(&published);
    let value = public_prompt.to_value();
    let mut keys: Vec<&str> = value.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, vec!["botId", "summary", "toolCallId", "toolName", "waitId"]);
    assert!(bridge.release_from_allow_list("w1", grant()).await.unwrap());
    assert_eq!(pending.await.unwrap(), replacement);
    assert!(!bridge.release_from_allow_list("w1", grant()).await.unwrap());
    assert_eq!(prepared.load(Ordering::SeqCst), 1);
    assert!(bridge.pending(None).is_empty());
}

/// ts: bridge: release claims before awaiting, rejection restores the card, and abort wins safely
#[tokio::test]
async fn bridge_release_claims_before_awaiting_rejection_restores_the_card_and_abort_wins_safely() {
    let started = Arc::new(Notify::new());
    let started_count = Arc::new(AtomicUsize::new(0));
    let sender_slot: Arc<Mutex<Option<oneshot::Sender<Option<BotApprovalDecision>>>>> = Arc::new(Mutex::new(None));
    let started_for = Arc::clone(&started);
    let count_for = Arc::clone(&started_count);
    let slot_for = Arc::clone(&sender_slot);
    let prepare: PrepareAllowListRelease = Arc::new(move |_| {
        let (sender, receiver) = oneshot::channel();
        *slot_for.lock().unwrap() = Some(sender);
        count_for.fetch_add(1, Ordering::SeqCst);
        started_for.notify_waiters();
        Box::pin(async move { Ok(receiver.await.unwrap_or(None)) })
    });
    let bridge = create_bot_approvals(BotApprovalsOptions::new(|_| Ok(())));
    let signal = BotSignal::new();
    let mut input = request("w1");
    input.signal = Some(signal.clone());
    input.allow_list = Some(BotApprovalAllowList {
        target: target(),
        requirements_fingerprint: "req".to_owned(),
        consent_revision: "old".to_owned(),
    });
    input.prepare_allow_list_release = Some(prepare);
    let pending = bridge.request(input);
    let bridge_for_release = bridge.clone();
    let first = tokio::spawn(async move { bridge_for_release.release_from_allow_list("w1", grant()).await });
    wait_for(|| started_count.load(Ordering::SeqCst) == 1).await;
    assert!(!bridge.decide("w1", "deny", None, None));
    sender_slot.lock().unwrap().take().unwrap().send(None).unwrap();
    assert!(!first.await.unwrap().unwrap());
    assert_eq!(bridge.pending(None).len(), 1);
    let bridge_for_release = bridge.clone();
    let second = tokio::spawn(async move { bridge_for_release.release_from_allow_list("w1", grant()).await });
    wait_for(|| started_count.load(Ordering::SeqCst) == 2).await;
    signal.abort("stop");
    let err = pending.await.unwrap_err();
    assert!(err.message().contains("stop"), "{:?}", err.message());
    sender_slot
        .lock()
        .unwrap()
        .take()
        .unwrap()
        .send(Some(decision("auto", "new", BotApprovalAnswer::Allow, BotApprovalSource::AllowList)))
        .ok();
    assert!(!second.await.unwrap().unwrap());
    assert!(!bridge.release_from_allow_list("w1", grant()).await.unwrap());
}

/// ts: bridge: a person answer wins before release and replacement withdraws the old callback
#[tokio::test]
async fn bridge_a_person_answer_wins_before_release_and_replacement_withdraws_the_old_callback() {
    let prepared = Arc::new(AtomicUsize::new(0));
    let prepared_for = Arc::clone(&prepared);
    let prepare: PrepareAllowListRelease = Arc::new(move |_| {
        prepared_for.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(None) })
    });
    let bridge = create_bot_approvals(BotApprovalsOptions::new(|_| Ok(())));
    let mut input = request("w1");
    input.allow_list = Some(BotApprovalAllowList {
        target: target(),
        requirements_fingerprint: "req".to_owned(),
        consent_revision: "old".to_owned(),
    });
    input.prepare_allow_list_release = Some(prepare.clone());
    let pending = bridge.request(input.clone());
    assert!(bridge.decide("w1", "deny", None, None));
    assert!(!bridge.release_from_allow_list("w1", grant()).await.unwrap());
    assert_eq!(pending.await.unwrap().answer, BotApprovalAnswer::Deny);
    assert_eq!(prepared.load(Ordering::SeqCst), 0);

    let signal = BotSignal::new();
    let mut old_input = input.clone();
    old_input.signal = Some(signal.clone());
    let old = bridge.request(old_input);
    let mut newer_input = input;
    newer_input.authorization_fingerprint = "new-attempt".to_owned();
    let newer = bridge.request(newer_input);
    let error = old.await.unwrap_err();
    let text = error.message().to_lowercase();
    assert!(text.contains("withdrawn") || text.contains("replaced"), "{text}");
    wait_for(|| bridge.pending(None).len() == 1).await;
    assert!(bridge.decide("w1", "allow", None, None));
    newer.await.unwrap();
    assert_eq!(prepared.load(Ordering::SeqCst), 0);
}

/// ts: bridge: failed publication leaves no retained pending capability
#[tokio::test]
async fn bridge_failed_publication_leaves_no_retained_pending_capability() {
    let prepared = Arc::new(AtomicUsize::new(0));
    let prepared_for = Arc::clone(&prepared);
    let prepare: PrepareAllowListRelease = Arc::new(move |_| {
        prepared_for.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(None) })
    });
    let bridge = create_bot_approvals(BotApprovalsOptions::new(|_| Err("window gone".to_owned())));
    let mut input = request("w1");
    input.allow_list = Some(BotApprovalAllowList {
        target: target(),
        requirements_fingerprint: "r".to_owned(),
        consent_revision: "c".to_owned(),
    });
    input.prepare_allow_list_release = Some(prepare);
    assert_error_contains(bridge.request(input).await, "unavailable");
    assert!(bridge.pending(None).is_empty());
    assert!(!bridge.release_from_allow_list("w1", grant()).await.unwrap());
    assert_eq!(prepared.load(Ordering::SeqCst), 0);
}

/// ts: bridge: expiry during a durable lookup cannot replay a saved human allowance
#[tokio::test]
async fn bridge_expiry_during_a_durable_lookup_cannot_replay_a_saved_human_allowance() {
    let current = Arc::new(AtomicBool::new(true));
    let current_for = Arc::clone(&current);
    let lookup: BotApprovalDecisionLookup = Arc::new(move |_, _, _| {
        let current = Arc::clone(&current_for);
        Box::pin(async move {
            current.store(false, Ordering::SeqCst);
            Ok(Some(decision("w1", "fp-w1", BotApprovalAnswer::Allow, BotApprovalSource::Person)))
        })
    });
    let bridge = create_bot_approvals(
        BotApprovalsOptions::new(|_| panic!("expired replay must not publish")).with_lookup_decision(lookup),
    );
    let current_for = Arc::clone(&current);
    let mut input = remembered_request("w1");
    input.assert_current = Some(Arc::new(move || {
        let current = Arc::clone(&current_for);
        Box::pin(async move {
            if !current.load(Ordering::SeqCst) {
                return Err(BotError::new("deadline expired"));
            }
            Ok(())
        })
    }));
    assert_error_contains(bridge.request(input).await, "deadline expired");
    assert!(bridge.pending(None).is_empty());
}

/// ts: bridge: retransmission before settlement bookkeeping preserves the first exact human answer
#[tokio::test]
async fn bridge_retransmission_before_settlement_bookkeeping_preserves_the_first_exact_human_answer() {
    let published = Arc::new(AtomicUsize::new(0));
    let published_for = Arc::clone(&published);
    let bridge = create_bot_approvals(BotApprovalsOptions::new(move |_| {
        published_for.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }));
    let mut input = request("w1");
    input.always = Some(BotApprovalOffer { key: "k".to_owned(), count: 3 });
    let first = bridge.request(input.clone());
    assert!(bridge.decide("w1", "allow", Some("always"), None));
    let retransmitted = bridge.request(input);
    let _ = bridge.decide("w1", "deny", None, None);
    let (first, retransmitted) = tokio::join!(first, retransmitted);
    assert_eq!(
        published.load(Ordering::SeqCst),
        1,
        "an answered in-flight attempt is shared until its bookkeeping finishes"
    );
    let expected = decision("w1", "fp-w1", BotApprovalAnswer::AllowAlways, BotApprovalSource::Person);
    assert_eq!(first.unwrap(), expected);
    assert_eq!(retransmitted.unwrap(), expected);
}

/// ts: bridge: the optional public offer copies only its key and count
#[tokio::test]
async fn bridge_the_optional_public_offer_copies_only_its_key_and_count() {
    let bridge = create_bot_approvals(BotApprovalsOptions::new(|_| Ok(())));
    let mut input = request("w1");
    input.always = Some(BotApprovalOffer { key: "k".to_owned(), count: 3 });
    let pending = bridge.request(input);
    let projected = public_bot_approval_prompt(&bridge.pending(None)[0]);
    bridge.decide("w1", "deny", None, None);
    pending.await.unwrap();
    assert_eq!(projected.always, Some(BotApprovalOffer { key: "k".to_owned(), count: 3 }));
    assert_eq!(projected.to_value().get("always").cloned(), Some(serde_json::json!({ "key": "k", "count": 3 })));
}

/// ts: bridge: unreadable tally evidence does not block an unremembered ${toolName} card
#[tokio::test]
async fn bridge_unreadable_tally_evidence_does_not_block_an_unremembered_card() {
    for tool_name in ["calendar__create_event", "computer_use"] {
        let directory = tempfile::tempdir().unwrap();
        let bot_directory = bot_session_directory(directory.path(), "bot-1").unwrap();
        std::fs::create_dir_all(&bot_directory).unwrap();
        std::fs::write(bot_directory.join(BOT_APPROVAL_TALLIES_FILE), "corrupt tally evidence").unwrap();
        let dir_for_tallies = directory.path().to_path_buf();
        let tallies = create_bot_approval_tallies(move || dir_for_tallies.clone(), None);
        let lookup_tallies = tallies.clone();
        let lookup: BotApprovalDecisionLookup = Arc::new(move |bot_id, id, fp| {
            let lookup_tallies = lookup_tallies.clone();
            let bot_id = bot_id.to_owned();
            let id = id.to_owned();
            let fp = fp.to_owned();
            Box::pin(async move { lookup_tallies.decision(&bot_id, &id, &fp).await })
        });
        let bridge = create_bot_approvals(BotApprovalsOptions::new(|_| Ok(())).with_lookup_decision(lookup));
        let mut input = request(tool_name);
        input.tool_name = tool_name.to_owned();
        let pending = bridge.request(input);
        wait_for(|| bridge.pending(None).len() == 1).await;
        assert!(bridge.decide(tool_name, "allow", None, None));
        assert_eq!(pending.await.unwrap().answer, BotApprovalAnswer::Allow);
        let error = bridge.request(remembered_request("remembered")).await.unwrap_err();
        let text = error.message().to_lowercase();
        assert!(["tally", "approval", "read", "repair"].iter().any(|word| text.contains(word)), "{text}");
        assert!(bridge.pending(None).is_empty(), "remembered classes remain fenced by the damaged evidence");
    }
}

/// ts: bridge: expiry settles a held automatic release without waiting for its callback (prepared=${prepared})
#[tokio::test]
async fn bridge_expiry_settles_a_held_automatic_release_without_waiting_for_its_callback() {
    for prepared in [false, true] {
        let sender_slot: Arc<Mutex<Option<oneshot::Sender<Option<BotApprovalDecision>>>>> = Arc::new(Mutex::new(None));
        let slot_for = Arc::clone(&sender_slot);
        let prepare: PrepareAllowListRelease = Arc::new(move |_| {
            let (sender, receiver) = oneshot::channel();
            *slot_for.lock().unwrap() = Some(sender);
            Box::pin(async move { Ok(receiver.await.unwrap_or(None)) })
        });
        let bridge = create_bot_approvals(BotApprovalsOptions::new(|_| Ok(())));
        let mut input = remembered_request("w1");
        input.prepare_allow_list_release = Some(prepare);
        let pending = bridge.request(input);
        let bridge_for_release = bridge.clone();
        let releasing = tokio::spawn(async move { bridge_for_release.release_from_allow_list("w1", grant()).await });
        wait_for(|| sender_slot.lock().unwrap().is_some()).await;
        assert!(bridge.decide("w1", "deny", None, Some(BotApprovalSource::Expiry)));
        let result = pending.await.unwrap();
        assert_eq!(result.id, "w1");
        assert_eq!(result.authorization_fingerprint, "fp-w1");
        assert_eq!(result.answer, BotApprovalAnswer::Deny);
        assert_eq!(result.source, BotApprovalSource::Expiry);
        assert_eq!(bridge.pending(None).len(), 0);
        let replacement =
            prepared.then(|| decision("automatic", "new", BotApprovalAnswer::Allow, BotApprovalSource::AllowList));
        sender_slot.lock().unwrap().take().unwrap().send(replacement).ok();
        assert!(!releasing.await.unwrap().unwrap());
    }
}

/// ts: bridge: publish throw after waiting registration withdraws once as unavailable and leaves no synchronous window
#[tokio::test]
async fn bridge_publish_throw_after_waiting_registration_withdraws_once_as_unavailable_and_leaves_no_synchronous_window()
 {
    let withdrawn: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let changes: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let prepared = Arc::new(AtomicUsize::new(0));
    let should_throw = Arc::new(AtomicBool::new(true));
    let throw_for = Arc::clone(&should_throw);
    let withdrawn_for = Arc::clone(&withdrawn);
    let changes_for = Arc::clone(&changes);
    let bridge =
        create_bot_approvals(
            BotApprovalsOptions::new(move |_| {
                if throw_for.load(Ordering::SeqCst) { Err("window gone".to_owned()) } else { Ok(()) }
            })
            .with_withdraw(move |prompt, outcome| {
                withdrawn_for.lock().unwrap().push((prompt.wait_id.clone(), outcome.as_str().to_owned()));
                changes_for.lock().unwrap().push(prompt.bot_id.clone());
            }),
        );
    let prepared_for = Arc::clone(&prepared);
    let prepare: PrepareAllowListRelease = Arc::new(move |_| {
        prepared_for.fetch_add(1, Ordering::SeqCst);
        Box::pin(async {
            Ok(Some(decision("auto", "auto-fp", BotApprovalAnswer::Allow, BotApprovalSource::AllowList)))
        })
    });
    let mut input = remembered_request("w1");
    input.prepare_allow_list_release = Some(prepare);
    let pending = bridge.request(input);
    assert!(bridge.pending(None).is_empty());
    assert!(!bridge.decide("w1", "allow", None, None));
    assert!(!bridge.release_from_allow_list("w1", grant()).await.unwrap());
    assert_eq!(prepared.load(Ordering::SeqCst), 0);
    assert_error_contains(pending.await, "unavailable");
    assert_eq!(*withdrawn.lock().unwrap(), vec![("w1".to_owned(), "unavailable".to_owned())]);
    assert_eq!(*changes.lock().unwrap(), vec!["bot-1".to_owned()]);

    should_throw.store(false, Ordering::SeqCst);
    let retry = bridge.request(request("w1"));
    assert_eq!(bridge.pending(None).len(), 1);
    assert!(bridge.decide("w1", "allow", None, None));
    assert_eq!(retry.await.unwrap().answer, BotApprovalAnswer::Allow);
    assert_eq!(
        *withdrawn.lock().unwrap(),
        vec![("w1".to_owned(), "unavailable".to_owned()), ("w1".to_owned(), "allowed".to_owned())]
    );
}

/// ts: bridge: re-entrant replacement that fails to publish still withdraws the shown original with its own prompt
#[tokio::test]
async fn bridge_reentrant_replacement_that_fails_to_publish_still_withdraws_the_shown_original_with_its_own_prompt() {
    let withdrawn: Arc<Mutex<Vec<(Option<String>, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let bridge_slot: Arc<Mutex<Option<BotApprovals>>> = Arc::new(Mutex::new(None));
    let replacement_slot: Arc<
        Mutex<Option<std::pin::Pin<Box<dyn std::future::Future<Output = BotResult<BotApprovalDecision>> + Send>>>>,
    > = Arc::new(Mutex::new(None));
    let withdrawn_for = Arc::clone(&withdrawn);
    let bridge_slot_for = Arc::clone(&bridge_slot);
    let replacement_for = Arc::clone(&replacement_slot);
    let bridge = create_bot_approvals(
        BotApprovalsOptions::new(move |prompt| {
            if prompt.authorization_fingerprint.as_deref() == Some("fp-second") {
                return Err("surface gone".to_owned());
            }
            let bridge = bridge_slot_for.lock().unwrap().clone().expect("bridge installed before request");
            let mut second = request("w1");
            second.authorization_fingerprint = "fp-second".to_owned();
            *replacement_for.lock().unwrap() = Some(bridge.request(second));
            Ok(())
        })
        .with_withdraw(move |prompt, outcome| {
            withdrawn_for.lock().unwrap().push((prompt.authorization_fingerprint.clone(), outcome.as_str().to_owned()));
        }),
    );
    *bridge_slot.lock().unwrap() = Some(bridge.clone());
    let mut first_input = request("w1");
    first_input.authorization_fingerprint = "fp-first".to_owned();
    let first = bridge.request(first_input);
    let first_error = first.await.unwrap_err();
    assert!(first_error.message().contains("The approval was replaced."), "{:?}", first_error.message());
    let replacement = replacement_slot.lock().unwrap().take().unwrap();
    assert_error_contains(replacement.await, "unavailable");
    assert!(bridge.pending(None).is_empty());
    assert_eq!(
        *withdrawn.lock().unwrap(),
        vec![
            (Some("fp-second".to_owned()), "unavailable".to_owned()),
            (Some("fp-first".to_owned()), "cancelled".to_owned())
        ]
    );
}

/// ts: bridge: identical waitId, botId, and fingerprint join one card; different fingerprint or botId replaces it
#[tokio::test]
async fn bridge_identical_wait_id_bot_id_and_fingerprint_join_one_card_different_fingerprint_or_bot_id_replaces_it() {
    let published: Arc<Mutex<Vec<(String, Option<String>)>>> = Arc::new(Mutex::new(Vec::new()));
    let withdrawn: Arc<Mutex<Vec<(String, Option<String>, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let published_for = Arc::clone(&published);
    let withdrawn_for = Arc::clone(&withdrawn);
    let bridge = create_bot_approvals(
        BotApprovalsOptions::new(move |prompt| {
            published_for.lock().unwrap().push((prompt.bot_id.clone(), prompt.authorization_fingerprint.clone()));
            Ok(())
        })
        .with_withdraw(move |prompt, outcome| {
            withdrawn_for.lock().unwrap().push((
                prompt.bot_id.clone(),
                prompt.authorization_fingerprint.clone(),
                outcome.as_str().to_owned(),
            ));
        }),
    );
    let first = bridge.request(request("w1"));
    let joined = bridge.request(request("w1"));
    assert_eq!(*published.lock().unwrap(), vec![("bot-1".to_owned(), Some("fp-w1".to_owned()))]);
    assert_eq!(bridge.pending(None).len(), 1);
    assert!(bridge.decide("w1", "allow", None, None));
    let (first, joined) = tokio::join!(first, joined);
    let expected = decision("w1", "fp-w1", BotApprovalAnswer::Allow, BotApprovalSource::Person);
    assert_eq!(first.unwrap(), expected);
    assert_eq!(joined.unwrap(), expected);

    let original = bridge.request(request("w2"));
    let mut diff_fp_input = request("w2");
    diff_fp_input.authorization_fingerprint = "fp-w2-v2".to_owned();
    let diff_fp = bridge.request(diff_fp_input.clone());
    let error = original.await.unwrap_err();
    assert!(error.message().contains("The approval was replaced."), "{:?}", error.message());
    assert_eq!(bridge.pending(None).len(), 1);
    assert_eq!(bridge.pending(None)[0].authorization_fingerprint.as_deref(), Some("fp-w2-v2"));

    let mut diff_bot_input = diff_fp_input;
    diff_bot_input.bot_id = "bot-2".to_owned();
    let diff_bot = bridge.request(diff_bot_input);
    let error = diff_fp.await.unwrap_err();
    assert!(error.message().contains("The approval was replaced."), "{:?}", error.message());
    assert!(bridge.pending(Some("bot-1")).is_empty());
    assert_eq!(bridge.pending(Some("bot-2")).len(), 1);
    assert!(bridge.decide("w2", "deny", None, None));
    assert_eq!(diff_bot.await.unwrap(), decision("w2", "fp-w2-v2", BotApprovalAnswer::Deny, BotApprovalSource::Person));
    assert_eq!(
        *withdrawn.lock().unwrap(),
        vec![
            ("bot-1".to_owned(), Some("fp-w1".to_owned()), "allowed".to_owned()),
            ("bot-1".to_owned(), Some("fp-w2".to_owned()), "cancelled".to_owned()),
            ("bot-1".to_owned(), Some("fp-w2-v2".to_owned()), "cancelled".to_owned()),
            ("bot-2".to_owned(), Some("fp-w2-v2".to_owned()), "denied".to_owned()),
        ]
    );
}

/// ts: bridge: late answers after abort, replacement, or Bot pause are rejected and cannot leak an Always scope
#[tokio::test]
async fn bridge_late_answers_after_abort_replacement_or_bot_pause_are_rejected_and_cannot_leak_an_always_scope() {
    let withdrawn: Arc<Mutex<Vec<(Option<String>, String, Option<BotApprovalSource>)>>> =
        Arc::new(Mutex::new(Vec::new()));
    let paused = Arc::new(AtomicBool::new(false));
    let withdrawn_for = Arc::clone(&withdrawn);
    let bridge = create_bot_approvals(BotApprovalsOptions::new(|_| Ok(())).with_withdraw(move |prompt, outcome| {
        withdrawn_for.lock().unwrap().push((
            prompt.authorization_fingerprint.clone(),
            outcome.as_str().to_owned(),
            prompt.decision_source,
        ));
    }));

    let first_abort = BotSignal::new();
    let mut first_input = request("w-leak");
    first_input.authorization_fingerprint = "fp-1".to_owned();
    first_input.always = Some(BotApprovalOffer { key: "k".to_owned(), count: 3 });
    first_input.signal = Some(first_abort.clone());
    let first = bridge.request(first_input);
    assert!(bridge.decide("w-leak", "allow", Some("always"), None));
    first_abort.abort("bot paused");
    let error = first.await.unwrap_err();
    assert!(error.message().contains("bot paused"), "{:?}", error.message());
    assert!(!bridge.decide("w-leak", "allow", None, None));

    let mut reused_input = request("w-leak");
    reused_input.authorization_fingerprint = "fp-2".to_owned();
    let reused = bridge.request(reused_input);
    assert!(bridge.decide("w-leak", "allow", None, None));
    assert_eq!(reused.await.unwrap(), decision("w-leak", "fp-2", BotApprovalAnswer::Allow, BotApprovalSource::Person));

    let mut replaced_input = request("w-rep");
    replaced_input.authorization_fingerprint = "fp-a".to_owned();
    replaced_input.always = Some(BotApprovalOffer { key: "k".to_owned(), count: 3 });
    let replaced = bridge.request(replaced_input);
    assert!(bridge.decide("w-rep", "allow", Some("always"), None));
    let mut replacement_input = request("w-rep");
    replacement_input.authorization_fingerprint = "fp-b".to_owned();
    let replacement = bridge.request(replacement_input);
    let error = replaced.await.unwrap_err();
    assert!(error.message().contains("The approval was replaced."), "{:?}", error.message());
    assert!(bridge.decide("w-rep", "allow", None, None));
    assert_eq!(
        replacement.await.unwrap(),
        decision("w-rep", "fp-b", BotApprovalAnswer::Allow, BotApprovalSource::Person)
    );
    assert!(!bridge.decide("w-rep", "deny", None, None));

    let pause_abort = BotSignal::new();
    let paused_for = Arc::clone(&paused);
    let prepare: PrepareAllowListRelease = Arc::new(|_| {
        Box::pin(async {
            Ok(Some(decision("auto", "auto-fp", BotApprovalAnswer::Allow, BotApprovalSource::AllowList)))
        })
    });
    let mut paused_input = remembered_request("w-pause");
    paused_input.signal = Some(pause_abort.clone());
    paused_input.assert_current = Some(Arc::new(move || {
        let paused = Arc::clone(&paused_for);
        Box::pin(async move {
            if paused.load(Ordering::SeqCst) {
                return Err(BotError::new("Bot is paused."));
            }
            Ok(())
        })
    }));
    paused_input.prepare_allow_list_release = Some(prepare);
    let waiting_while_paused = tokio::spawn(bridge.request(paused_input));
    wait_for(|| bridge.pending(None).iter().any(|prompt| prompt.wait_id == "w-pause")).await;
    paused.store(true, Ordering::SeqCst);
    pause_abort.abort("Bot paused");
    assert!(!bridge.decide("w-pause", "allow", None, None));
    assert!(!bridge.release_from_allow_list("w-pause", grant()).await.unwrap());
    let error = waiting_while_paused.await.unwrap().unwrap_err();
    assert!(error.message().contains("Bot paused"), "{:?}", error.message());
    let paused_for = Arc::clone(&paused);
    let mut again = remembered_request("w-pause");
    again.assert_current = Some(Arc::new(move || {
        let paused = Arc::clone(&paused_for);
        Box::pin(async move {
            if paused.load(Ordering::SeqCst) {
                return Err(BotError::new("Bot is paused."));
            }
            Ok(())
        })
    }));
    assert_error_contains(bridge.request(again).await, "Bot is paused.");
    assert!(bridge.pending(None).is_empty());
    let withdrawn = withdrawn.lock().unwrap();
    let last = withdrawn.last().unwrap();
    assert_eq!(last.0.as_deref(), Some("fp-w-pause"));
    assert_eq!(last.1, "cancelled");
    assert_eq!(last.2, None);
}

/// rust-only: main keeps the cards in a `Map`, which lists them in the order they were asked
/// (bot-approvals.ts `pending`); a phone and `aiden bots approvals` show the first one
#[tokio::test]
async fn cards_are_listed_in_the_order_they_were_asked() {
    let bridge = create_bot_approvals(BotApprovalsOptions::new(|_| Ok(())));
    let asked: Vec<String> = (0..12).map(|number| format!("w{number}")).collect();
    let answers: Vec<_> = asked.iter().map(|wait_id| tokio::spawn(bridge.request(request(wait_id)))).collect();
    let listed = || bridge.pending(None).into_iter().map(|prompt| prompt.wait_id).collect::<Vec<_>>();
    assert_eq!(listed(), asked);
    assert!(bridge.decide("w0", "deny", None, None));
    wait_for(|| listed() == asked[1..]).await;
    for wait_id in &asked[1..] {
        assert!(bridge.decide(wait_id, "deny", None, None));
    }
    for answer in answers {
        assert_eq!(answer.await.unwrap().unwrap().answer, BotApprovalAnswer::Deny);
    }
}
