//! port-of: main/services/bot-runtime/bot-approval-tallies.test.ts

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use aiden_approvals::rules::{MemoryRulesStore, ToolApprovalRuleBook, empty_tool_approval_rules_document};
use aiden_bot_runtime::bot_approval_tallies::{
    BOT_APPROVAL_TALLIES_FILE, BotApprovalAnswer, BotApprovalDecision, BotApprovalDecisionEntry, BotApprovalSource,
    BotApprovalTallyKey, create_bot_approval_tallies,
};
use aiden_bot_runtime::contracts::bot_session_directory;
use aiden_shared::tool_approval_scope::BotApprovalRuleTarget;
use tempfile::TempDir;

fn connection() -> BotApprovalRuleTarget {
    BotApprovalRuleTarget::Connection { server_id: "gcal".to_owned(), tool: "create_event".to_owned() }
}

struct Fixture {
    _dir: TempDir,
    dir: PathBuf,
    clock: Arc<Mutex<i64>>,
    next_id: Mutex<u32>,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        Self { _dir: dir, dir: path, clock: Arc::new(Mutex::new(1_793_793_600_000)), next_id: Mutex::new(0) }
    }

    fn tallies(&self) -> aiden_bot_runtime::bot_approval_tallies::BotApprovalTallies {
        let dir = self.dir.clone();
        let clock = Arc::clone(&self.clock);
        create_bot_approval_tallies(move || dir.clone(), Some(Arc::new(move || *clock.lock().unwrap())))
    }

    fn person(&self, answer: BotApprovalAnswer, offered: bool) -> BotApprovalDecisionEntry {
        let mut id = self.next_id.lock().unwrap();
        *id += 1;
        BotApprovalDecisionEntry {
            decision: BotApprovalDecision {
                id: format!("decision-{id}"),
                authorization_fingerprint: format!("fingerprint-{id}"),
                answer,
                source: BotApprovalSource::Person,
            },
            offered,
            decided_at: None,
            publication_context: None,
        }
    }

    fn at(&self, days: i64, ms: i64) {
        *self.clock.lock().unwrap() = 1_793_793_600_000 + days * 86_400_000 + ms;
    }
}

/// ts: an absent ledger has no decisions or nudge and read-only queries create no file
#[tokio::test]
async fn an_absent_ledger_has_no_decisions_or_nudge_and_read_only_queries_create_no_file() {
    let fixture = Fixture::new();
    let tallies = fixture.tallies();
    assert_eq!(tallies.decision("bot:a", "missing", "fp").await.unwrap(), None);
    assert_eq!(tallies.nudge("bot:a", BotApprovalTallyKey::Target(connection())).await.unwrap(), None);
    let file = bot_session_directory(&fixture.dir, "bot:a").join(BOT_APPROVAL_TALLIES_FILE);
    assert!(!file.exists());
}

/// ts: offers on the third approval and retains the exact inclusive 14-day boundary
#[tokio::test]
async fn offers_on_the_third_approval_and_retains_the_exact_inclusive_14_day_boundary() {
    let fixture = Fixture::new();
    let tallies = fixture.tallies();
    let key = BotApprovalTallyKey::Target(connection());
    assert_eq!(
        tallies
            .record("bot:a", key.clone(), fixture.person(BotApprovalAnswer::Allow, false), None)
            .await
            .unwrap()
            .counted,
        true
    );
    tallies.record("bot:a", key.clone(), fixture.person(BotApprovalAnswer::Allow, false), None).await.unwrap();
    assert_eq!(tallies.nudge("bot:a", key.clone()).await.unwrap(), None);
    tallies.record("bot:a", key.clone(), fixture.person(BotApprovalAnswer::Allow, false), None).await.unwrap();
    assert_eq!(tallies.nudge("bot:a", key.clone()).await.unwrap(), Some(3));
    fixture.at(14, 0);
    assert_eq!(tallies.nudge("bot:a", key.clone()).await.unwrap(), Some(3));
    fixture.at(14, 1);
    assert_eq!(tallies.nudge("bot:a", key).await.unwrap(), None);
}

/// ts: one person denial withholds the offer through 14 days, then three recent approvals offer again
#[tokio::test]
async fn one_person_denial_withholds_the_offer_through_14_days_then_three_recent_approvals_offer_again() {
    let fixture = Fixture::new();
    let tallies = fixture.tallies();
    let key = BotApprovalTallyKey::Target(connection());
    let allow = || fixture.person(BotApprovalAnswer::Allow, false);
    tallies.record("bot:a", key.clone(), allow(), None).await.unwrap();
    tallies.record("bot:a", key.clone(), allow(), None).await.unwrap();
    fixture.at(1, 0);
    tallies.record("bot:a", key.clone(), allow(), None).await.unwrap();
    fixture.at(2, 0);
    tallies.record("bot:a", key.clone(), allow(), None).await.unwrap();
    tallies.record("bot:a", key.clone(), allow(), None).await.unwrap();
    fixture.at(3, 0);
    assert!(
        tallies
            .record("bot:a", key.clone(), fixture.person(BotApprovalAnswer::Deny, false), None)
            .await
            .unwrap()
            .counted
    );
    fixture.at(4, 0);
    assert_eq!(tallies.nudge("bot:a", key.clone()).await.unwrap(), None);
    fixture.at(15, 0);
    tallies.record("bot:a", key.clone(), allow(), None).await.unwrap();
    fixture.at(16, 0);
    tallies.record("bot:a", key.clone(), allow(), None).await.unwrap();
    fixture.at(17, 0);
    tallies.record("bot:a", key.clone(), allow(), None).await.unwrap();
    assert_eq!(tallies.nudge("bot:a", key.clone()).await.unwrap(), None, "a denial exactly 14 days ago still counts");
    fixture.at(17, 1);
    assert_eq!(tallies.nudge("bot:a", key).await.unwrap(), Some(3));
}

// ---------------------------------------------------------------------------
// Receipt, hint, publication and durability cases.
// ---------------------------------------------------------------------------

use std::os::unix::fs::PermissionsExt as _;

use aiden_bot_runtime::bot_approval_tallies::{
    BotApprovalHintContext, BotApprovalOrigin, BotApprovalPublicationContext, BotApprovalPublicationStatus,
    BotApprovalRecordingContext, BotApprovalTallyResult,
};
use serde_json::{Value, json};

const START: i64 = 1_793_793_600_000;
const DAY: i64 = 86_400_000;

fn cal_key() -> BotApprovalTallyKey {
    BotApprovalTallyKey::Target(connection())
}

fn folder_key(path: &str) -> BotApprovalTallyKey {
    BotApprovalTallyKey::Folder { path: path.to_owned() }
}

impl Fixture {
    fn file_path(&self, bot_id: &str) -> PathBuf {
        bot_session_directory(&self.dir, bot_id).join(BOT_APPROVAL_TALLIES_FILE)
    }

    fn document(&self, bot_id: &str) -> Value {
        serde_json::from_str(&std::fs::read_to_string(self.file_path(bot_id)).unwrap()).unwrap()
    }

    fn person_entry(
        &self,
        answer: BotApprovalAnswer,
        offered: bool,
        source: BotApprovalSource,
    ) -> BotApprovalDecisionEntry {
        let mut entry = self.person(answer, offered);
        entry.decision.source = source;
        entry
    }

    async fn allow_with(
        &self,
        tallies: &aiden_bot_runtime::bot_approval_tallies::BotApprovalTallies,
        key: BotApprovalTallyKey,
    ) -> BotApprovalTallyResult {
        tallies.record("bot:a", key, self.person(BotApprovalAnswer::Allow, false), None).await.unwrap()
    }
}

fn result(counted: bool, hint_count: Option<u32>) -> BotApprovalTallyResult {
    BotApprovalTallyResult { counted, hint_count, hint: None }
}

fn assert_unreadable(error: &aiden_bot_runtime::error::BotError) {
    let text = error.message().to_ascii_lowercase();
    assert!(text.contains("read") || text.contains("receipt") || text.contains("ledger"), "{text}");
}

/// ts: hint ownership is atomic, at most once per seven days, and replay never moves its cooldown
#[tokio::test]
async fn hint_ownership_is_atomic_at_most_once_per_seven_days_and_replay_never_moves_its_cooldown() {
    let f = Fixture::new();
    let tallies = f.tallies();
    for _ in 0..3 {
        f.allow_with(&tallies, cal_key()).await;
    }
    let first = f.person(BotApprovalAnswer::Allow, true);
    assert_eq!(tallies.record("bot:a", cal_key(), first.clone(), None).await.unwrap(), result(true, Some(4)));
    f.at(6, 0);
    assert_eq!(
        tallies.record("bot:a", cal_key(), f.person(BotApprovalAnswer::Allow, true), None).await.unwrap(),
        result(true, None)
    );
    f.at(7, 0);
    assert_eq!(
        tallies.record("bot:a", cal_key(), f.person(BotApprovalAnswer::Allow, true), None).await.unwrap(),
        result(true, Some(6))
    );
    f.at(13, 0);
    assert_eq!(f.tallies().record("bot:a", cal_key(), first, None).await.unwrap(), result(true, Some(4)));
    f.at(14, 0);
    assert_eq!(
        tallies.record("bot:a", cal_key(), f.person(BotApprovalAnswer::Allow, true), None).await.unwrap(),
        result(true, Some(7))
    );
}

/// ts: live hint provenance and display are snapshotted independently of the advancing event clock
#[tokio::test]
async fn live_hint_provenance_and_display_are_snapshotted_independently_of_the_advancing_event_clock() {
    let f = Fixture::new();
    let tallies = f.tallies();
    for _ in 0..3 {
        f.allow_with(&tallies, cal_key()).await;
    }
    let mut decision = f.person(BotApprovalAnswer::Allow, true);
    decision.decided_at = Some(START);
    let context = BotApprovalRecordingContext {
        origin: Some(BotApprovalOrigin::Live),
        hint: Some(BotApprovalHintContext {
            label: "Create event".to_owned(),
            choice: "Always allow for Ada".to_owned(),
            place: None,
        }),
        ..Default::default()
    };
    f.at(0, 5);
    let recorded = tallies.record("bot:a", cal_key(), decision.clone(), Some(context)).await.unwrap();
    assert_eq!(recorded.hint_count, Some(4));
    assert!(recorded.hint.as_deref().unwrap_or("").contains("“Create event” 4 times"), "{:?}", recorded.hint);
    let bytes = std::fs::read_to_string(f.file_path("bot:a")).unwrap();
    let ledger: Value = serde_json::from_str(&bytes).unwrap();
    let decisions = ledger["decisions"].as_array().unwrap();
    assert_eq!(decisions.last().unwrap()["at"], START, "the recorded event time is the validated original time");
    f.at(8, 0);
    let replay = f
        .tallies()
        .record(
            "bot:a",
            cal_key(),
            decision,
            Some(BotApprovalRecordingContext { origin: Some(BotApprovalOrigin::Historical), ..Default::default() }),
        )
        .await
        .unwrap();
    assert_eq!(replay, recorded);
    assert_eq!(std::fs::read_to_string(f.file_path("bot:a")).unwrap(), bytes);
}

/// ts: historical settlement at exactly now never consumes the next live hint entitlement
#[tokio::test]
async fn historical_settlement_at_exactly_now_never_consumes_the_next_live_hint_entitlement() {
    let f = Fixture::new();
    let tallies = f.tallies();
    for _ in 0..3 {
        f.allow_with(&tallies, cal_key()).await;
    }
    let mut historical = f.person(BotApprovalAnswer::Allow, true);
    historical.decided_at = Some(START);
    assert_eq!(
        tallies
            .record(
                "bot:a",
                cal_key(),
                historical.clone(),
                Some(BotApprovalRecordingContext { origin: Some(BotApprovalOrigin::Historical), ..Default::default() }),
            )
            .await
            .unwrap(),
        result(true, None)
    );
    assert_eq!(
        tallies.record("bot:a", cal_key(), f.person(BotApprovalAnswer::Allow, true), None).await.unwrap(),
        result(true, Some(5))
    );
    assert_eq!(
        f.tallies()
            .record(
                "bot:a",
                cal_key(),
                historical,
                Some(BotApprovalRecordingContext { origin: Some(BotApprovalOrigin::Live), ..Default::default() }),
            )
            .await
            .unwrap(),
        result(true, None)
    );
}

/// ts: a hint requires an offered eligible Allow once; Always and denial never own a hint
#[tokio::test]
async fn a_hint_requires_an_offered_eligible_allow_once_always_and_denial_never_own_a_hint() {
    let f = Fixture::new();
    let tallies = f.tallies();
    assert_eq!(
        tallies.record("bot:a", cal_key(), f.person(BotApprovalAnswer::Allow, true), None).await.unwrap(),
        result(true, None)
    );
    tallies.record("bot:a", cal_key(), f.person(BotApprovalAnswer::Allow, false), None).await.unwrap();
    tallies.record("bot:a", cal_key(), f.person(BotApprovalAnswer::Allow, false), None).await.unwrap();
    assert_eq!(
        tallies.record("bot:a", cal_key(), f.person(BotApprovalAnswer::AllowAlways, true), None).await.unwrap(),
        result(true, None)
    );
    assert_eq!(
        tallies.record("bot:a", cal_key(), f.person(BotApprovalAnswer::Allow, false), None).await.unwrap(),
        result(true, None)
    );
    assert_eq!(
        tallies.record("bot:a", cal_key(), f.person(BotApprovalAnswer::Deny, true), None).await.unwrap(),
        result(true, None)
    );
    assert_eq!(
        tallies.record("bot:a", cal_key(), f.person(BotApprovalAnswer::Allow, true), None).await.unwrap(),
        result(true, None)
    );
}

/// ts: connection, site and folder classes and different Bots remain independent
#[tokio::test]
async fn connection_site_and_folder_classes_and_different_bots_remain_independent() {
    let f = Fixture::new();
    let tallies = f.tallies();
    for _ in 0..3 {
        f.allow_with(&tallies, cal_key()).await;
    }
    f.allow_with(&tallies, folder_key("/Users/p/Taxes")).await;
    f.allow_with(&tallies, folder_key("/Users/p/Taxes")).await;
    let site = BotApprovalTallyKey::Target(BotApprovalRuleTarget::Site {
        host: "amazon.com".to_owned(),
        action: aiden_shared::tool_approval_scope::BotApprovalSiteAction::Click,
    });
    f.allow_with(&tallies, site.clone()).await;
    let other_bot = tallies.record("bot:b", cal_key(), f.person(BotApprovalAnswer::Allow, false), None).await.unwrap();
    assert_eq!(other_bot, result(true, None));
    assert_eq!(tallies.nudge("bot:a", cal_key()).await.unwrap(), Some(3));
    assert_eq!(tallies.nudge("bot:a", folder_key("/Users/p/Taxes")).await.unwrap(), None);
    assert_eq!(tallies.nudge("bot:a", site).await.unwrap(), None);
    assert_eq!(tallies.nudge("bot:b", cal_key()).await.unwrap(), None);
    let delete = BotApprovalTallyKey::Target(BotApprovalRuleTarget::Connection {
        server_id: "gcal".to_owned(),
        tool: "delete_event".to_owned(),
    });
    assert_eq!(tallies.nudge("bot:a", delete).await.unwrap(), None);
    f.allow_with(&tallies, folder_key("/Users/p/Taxes")).await;
    tallies.forget("bot:a", cal_key()).await.unwrap();
    assert_eq!(tallies.nudge("bot:a", cal_key()).await.unwrap(), None);
    assert_eq!(tallies.nudge("bot:a", folder_key("/Users/p/Taxes")).await.unwrap(), Some(3));
}

/// ts: approval history survives reopen, caps at 20, and the private file is mode 0600
#[tokio::test]
async fn approval_history_survives_reopen_caps_at_20_and_the_private_file_is_mode_0600() {
    let f = Fixture::new();
    let tallies = f.tallies();
    for index in 0..30 {
        f.at(0, index);
        f.allow_with(&tallies, cal_key()).await;
    }
    assert_eq!(f.tallies().nudge("bot:a", cal_key()).await.unwrap(), Some(20));
    let stored = f.document("bot:a");
    let classes = stored["classes"].as_array().unwrap();
    assert_eq!(classes.len(), 1);
    let expected: Vec<i64> = (0..20).map(|index| START + 10 + index).collect();
    assert_eq!(
        classes[0]["allowed"].as_array().unwrap().iter().map(Value::as_i64).collect::<Vec<_>>(),
        expected.into_iter().map(Some).collect::<Vec<_>>()
    );
    assert_eq!(stored["decisions"].as_array().unwrap().len(), 30, "the display cap must never remove replay receipts");
    let mode = std::fs::metadata(f.file_path("bot:a")).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    f.at(14, 30);
    assert_eq!(tallies.nudge("bot:a", cal_key()).await.unwrap(), None);
}

/// ts: crash after commit before task memo replays the original result and immutable person decision
#[tokio::test]
async fn crash_after_commit_before_task_memo_replays_the_original_result_and_immutable_person_decision() {
    let f = Fixture::new();
    let tallies = f.tallies();
    for _ in 0..3 {
        f.allow_with(&tallies, cal_key()).await;
    }
    let decision = f.person(BotApprovalAnswer::Allow, true);
    let expected = result(true, Some(4));
    assert_eq!(tallies.record("bot:a", cal_key(), decision.clone(), None).await.unwrap(), expected);
    let bytes = std::fs::read_to_string(f.file_path("bot:a")).unwrap();
    f.at(30, 0);
    let restarted = f.tallies();
    assert_eq!(restarted.record("bot:a", cal_key(), decision.clone(), None).await.unwrap(), expected);
    assert_eq!(restarted.record("bot:a", cal_key(), decision.clone(), None).await.unwrap(), expected);
    assert_eq!(
        std::fs::read_to_string(f.file_path("bot:a")).unwrap(),
        bytes,
        "an exact replay does not rewrite the ledger"
    );
    assert_eq!(
        restarted.decision("bot:a", &decision.decision.id, &decision.decision.authorization_fingerprint).await.unwrap(),
        Some(decision.decision.clone())
    );
    assert_eq!(restarted.decision("bot:a", &decision.decision.id, "different-requirements").await.unwrap(), None);
    assert_eq!(restarted.nudge("bot:a", cal_key()).await.unwrap(), None);
}

/// ts: an existing decision id cannot change fingerprint, class, answer, provenance or offered state
#[tokio::test]
async fn an_existing_decision_id_cannot_change_fingerprint_class_answer_provenance_or_offered_state() {
    let f = Fixture::new();
    let tallies = f.tallies();
    let decision = f.person(BotApprovalAnswer::Allow, false);
    tallies.record("bot:a", cal_key(), decision.clone(), None).await.unwrap();
    let before = std::fs::read_to_string(f.file_path("bot:a")).unwrap();
    let mut changed = decision.clone();
    changed.decision.authorization_fingerprint = "new".to_owned();
    assert!(
        tallies
            .record("bot:a", cal_key(), changed, None)
            .await
            .unwrap_err()
            .message()
            .to_ascii_lowercase()
            .contains("changed")
    );
    assert!(tallies.record("bot:a", folder_key("/Users/p/Taxes"), decision.clone(), None).await.is_err());
    let mut changed = decision.clone();
    changed.decision.answer = BotApprovalAnswer::Deny;
    assert!(tallies.record("bot:a", cal_key(), changed, None).await.is_err());
    let mut changed = decision.clone();
    changed.decision.source = BotApprovalSource::Expiry;
    assert!(tallies.record("bot:a", cal_key(), changed, None).await.is_err());
    let mut changed = decision.clone();
    changed.offered = true;
    assert!(tallies.record("bot:a", cal_key(), changed, None).await.is_err());
    assert_eq!(std::fs::read_to_string(f.file_path("bot:a")).unwrap(), before);
    assert_eq!(tallies.record("bot:a", cal_key(), decision, None).await.unwrap(), result(true, None));
}

/// ts: record snapshots caller inputs before asynchronous work
#[tokio::test]
async fn record_snapshots_caller_inputs_before_asynchronous_work() {
    let f = Fixture::new();
    let tallies = f.tallies();
    let decision = f.person(BotApprovalAnswer::Allow, false);
    let identity = decision.decision.clone();
    let pending = tallies.record("bot:a", cal_key(), decision, None);
    let recorded = pending.await.unwrap();
    assert_eq!(recorded, result(true, None));
    assert_eq!(
        tallies.decision("bot:a", &identity.id, &identity.authorization_fingerprint).await.unwrap(),
        Some(identity)
    );
    f.allow_with(&tallies, cal_key()).await;
    f.allow_with(&tallies, cal_key()).await;
    assert_eq!(tallies.nudge("bot:a", cal_key()).await.unwrap(), Some(3));
}

/// ts: concurrent replay and fresh decisions across reopened factories never lose or duplicate receipts
#[tokio::test]
async fn concurrent_replay_and_fresh_decisions_across_reopened_factories_never_lose_or_duplicate_receipts() {
    let f = Fixture::new();
    let tallies = f.tallies();
    let first = f.person(BotApprovalAnswer::Allow, false);
    let other = f.tallies();
    let mut handles = Vec::new();
    for index in 0..30 {
        let tallies = if index % 2 == 1 { other.clone() } else { tallies.clone() };
        let entry = first.clone();
        handles.push(tokio::spawn(async move { tallies.record("bot:a", cal_key(), entry, None).await.unwrap() }));
    }
    for handle in handles {
        assert_eq!(handle.await.unwrap(), result(true, None));
    }
    assert_eq!(f.document("bot:a")["decisions"].as_array().unwrap().len(), 1);
    assert_eq!(tallies.nudge("bot:a", cal_key()).await.unwrap(), None);
    let mut handles = Vec::new();
    for index in 0..30 {
        let tallies = if index % 2 == 1 { other.clone() } else { tallies.clone() };
        let entry = f.person(BotApprovalAnswer::Allow, false);
        handles.push(tokio::spawn(async move { tallies.record("bot:a", cal_key(), entry, None).await.unwrap() }));
    }
    for handle in handles {
        handle.await.unwrap();
    }
    assert_eq!(f.document("bot:a")["decisions"].as_array().unwrap().len(), 31);
    assert_eq!(tallies.nudge("bot:a", cal_key()).await.unwrap(), Some(20));
}

/// ts: two concurrent offered decisions assign one hint entitlement
#[tokio::test]
async fn two_concurrent_offered_decisions_assign_one_hint_entitlement() {
    let f = Fixture::new();
    let tallies = f.tallies();
    for _ in 0..3 {
        f.allow_with(&tallies, cal_key()).await;
    }
    let first = f.person(BotApprovalAnswer::Allow, true);
    let second = f.person(BotApprovalAnswer::Allow, true);
    let open = f.tallies();
    let (one, two) = tokio::join!(
        tallies.record("bot:a", cal_key(), first.clone(), None),
        open.record("bot:a", cal_key(), second, None),
    );
    assert_eq!(one.unwrap(), result(true, Some(4)));
    assert_eq!(two.unwrap(), result(true, None));
    assert_eq!(f.tallies().record("bot:a", cal_key(), first, None).await.unwrap(), result(true, Some(4)));
}

/// ts: forgetting a class retains receipts, pending Always entitlement, and hint cooldown
#[tokio::test]
async fn forgetting_a_class_retains_receipts_pending_always_entitlement_and_hint_cooldown() {
    let f = Fixture::new();
    let tallies = f.tallies();
    for _ in 0..3 {
        f.allow_with(&tallies, cal_key()).await;
    }
    let hinted = f.person(BotApprovalAnswer::Allow, true);
    tallies.record("bot:a", cal_key(), hinted.clone(), None).await.unwrap();
    let always = f.person(BotApprovalAnswer::AllowAlways, true);
    tallies.record("bot:a", cal_key(), always.clone(), None).await.unwrap();
    tallies.forget("bot:a", cal_key()).await.unwrap();
    assert_eq!(tallies.nudge("bot:a", cal_key()).await.unwrap(), None);
    let reopened = f.tallies();
    assert_eq!(reopened.record("bot:a", cal_key(), hinted, None).await.unwrap(), result(true, Some(4)));
    assert_eq!(reopened.record("bot:a", cal_key(), always.clone(), None).await.unwrap(), result(true, None));
    assert_eq!(
        reopened.decision("bot:a", &always.decision.id, &always.decision.authorization_fingerprint).await.unwrap(),
        Some(always.decision.clone())
    );
    assert_eq!(tallies.nudge("bot:a", cal_key()).await.unwrap(), None, "replay never restores cleared counts");
    f.at(1, 0);
    for _ in 0..3 {
        f.allow_with(&tallies, cal_key()).await;
    }
    assert_eq!(
        reopened.record("bot:a", cal_key(), f.person(BotApprovalAnswer::Allow, true), None).await.unwrap(),
        result(true, None)
    );
    f.at(7, 1);
    assert_eq!(
        reopened.record("bot:a", cal_key(), f.person(BotApprovalAnswer::Allow, true), None).await.unwrap(),
        result(true, Some(5))
    );
}

/// ts: 100-class eviction never erases replay protection or hint cooldown
#[tokio::test]
async fn hundred_class_eviction_never_erases_replay_protection_or_hint_cooldown() {
    let f = Fixture::new();
    let tallies = f.tallies();
    for _ in 0..3 {
        f.allow_with(&tallies, cal_key()).await;
    }
    let hinted = f.person(BotApprovalAnswer::Allow, true);
    tallies.record("bot:a", cal_key(), hinted.clone(), None).await.unwrap();
    for index in 0..100 {
        let key = BotApprovalTallyKey::Target(BotApprovalRuleTarget::Connection {
            server_id: "gcal".to_owned(),
            tool: format!("tool{index}"),
        });
        f.allow_with(&tallies, key).await;
    }
    let stored = f.document("bot:a");
    assert_eq!(stored["classes"].as_array().unwrap().len(), 100);
    assert_eq!(stored["decisions"].as_array().unwrap().len(), 104);
    assert_eq!(tallies.nudge("bot:a", cal_key()).await.unwrap(), None);
    assert_eq!(f.tallies().record("bot:a", cal_key(), hinted, None).await.unwrap(), result(true, Some(4)));
    assert_eq!(tallies.nudge("bot:a", cal_key()).await.unwrap(), None);
    f.at(1, 0);
    for _ in 0..3 {
        f.allow_with(&tallies, cal_key()).await;
    }
    assert_eq!(
        tallies.record("bot:a", cal_key(), f.person(BotApprovalAnswer::Allow, true), None).await.unwrap(),
        result(true, None)
    );
}

/// ts: recent denials survive class eviction and class forget
#[tokio::test]
async fn recent_denials_survive_class_eviction_and_class_forget() {
    let f = Fixture::new();
    let tallies = f.tallies();
    tallies.record("bot:a", cal_key(), f.person(BotApprovalAnswer::Deny, false), None).await.unwrap();
    tallies.forget("bot:a", cal_key()).await.unwrap();
    for index in 0..101 {
        let key = BotApprovalTallyKey::Target(BotApprovalRuleTarget::Connection {
            server_id: "gcal".to_owned(),
            tool: format!("tool{index}"),
        });
        f.allow_with(&tallies, key).await;
    }
    f.at(1, 0);
    for _ in 0..3 {
        f.allow_with(&tallies, cal_key()).await;
    }
    assert_eq!(tallies.nudge("bot:a", cal_key()).await.unwrap(), None);
    assert_eq!(
        tallies.record("bot:a", cal_key(), f.person(BotApprovalAnswer::Allow, true), None).await.unwrap(),
        result(true, None)
    );
}

/// ts: non-person decisions persist their provenance but never count, deny or own a hint
#[tokio::test]
async fn non_person_decisions_persist_their_provenance_but_never_count_deny_or_own_a_hint() {
    let f = Fixture::new();
    let tallies = f.tallies();
    for _ in 0..3 {
        f.allow_with(&tallies, cal_key()).await;
    }
    let expiry = f.person_entry(BotApprovalAnswer::Deny, true, BotApprovalSource::Expiry);
    let sibling = f.person_entry(BotApprovalAnswer::Allow, true, BotApprovalSource::AllowList);
    assert_eq!(tallies.record("bot:a", cal_key(), expiry.clone(), None).await.unwrap(), result(false, None));
    assert_eq!(tallies.record("bot:a", cal_key(), sibling.clone(), None).await.unwrap(), result(false, None));
    assert_eq!(tallies.nudge("bot:a", cal_key()).await.unwrap(), Some(3));
    assert_eq!(
        f.tallies().decision("bot:a", &expiry.decision.id, &expiry.decision.authorization_fingerprint).await.unwrap(),
        Some(expiry.decision.clone())
    );
    assert_eq!(f.tallies().record("bot:a", cal_key(), sibling, None).await.unwrap(), result(false, None));
    assert_eq!(
        tallies.record("bot:a", cal_key(), f.person(BotApprovalAnswer::Allow, true), None).await.unwrap(),
        result(true, Some(4))
    );
    assert_eq!(f.document("bot:a")["decisions"].as_array().unwrap().len(), 6);
}

/// ts: malformed JSON is preserved and cannot reset replay protection, even after a later repair
#[tokio::test]
async fn malformed_json_is_preserved_and_cannot_reset_replay_protection_even_after_a_later_repair() {
    let f = Fixture::new();
    let tallies = f.tallies();
    let decision = f.person(BotApprovalAnswer::Allow, false);
    tallies.record("bot:a", cal_key(), decision.clone(), None).await.unwrap();
    let evidence = "{\"version\":1,\"decisions\":[";
    std::fs::write(f.file_path("bot:a"), evidence).unwrap();
    let error = f.tallies().record("bot:a", cal_key(), decision.clone(), None).await.unwrap_err();
    assert_unreadable(&error);
    assert_eq!(std::fs::read_to_string(f.file_path("bot:a")).unwrap(), evidence);
    assert_unreadable(
        &tallies
            .decision("bot:a", &decision.decision.id, &decision.decision.authorization_fingerprint)
            .await
            .unwrap_err(),
    );
    assert_unreadable(&tallies.nudge("bot:a", cal_key()).await.unwrap_err());
    assert_unreadable(&tallies.forget("bot:a", cal_key()).await.unwrap_err());
    std::fs::write(f.file_path("bot:a"), json!({ "version": 1, "classes": [], "decisions": [] }).to_string()).unwrap();
    assert_unreadable(&f.tallies().record("bot:a", cal_key(), decision, None).await.unwrap_err());
}

/// ts: malformed or missing receipt state is refused without salvaging a partial ledger
#[tokio::test]
async fn malformed_or_missing_receipt_state_is_refused_without_salvaging_a_partial_ledger() {
    let variants: [(&str, fn(&mut Value)); 9] = [
        ("missing receipts", |v| {
            v.as_object_mut().unwrap().remove("decisions");
        }),
        ("duplicate identity", |v| {
            let first = v["decisions"][0].clone();
            v["decisions"].as_array_mut().unwrap().push(first);
        }),
        ("bad provenance", |v| {
            v["decisions"][0]["source"] = json!("renderer");
        }),
        ("invalid count", |v| {
            v["decisions"][0]["result"] = json!({ "counted": false });
        }),
        ("bad class", |v| {
            v["classes"][0]["allowed"] = json!([-1]);
        }),
        ("missing cache identities", |v| {
            v["classes"][0].as_object_mut().unwrap().remove("allowedDecisionIds");
        }),
        ("wrong cache identity", |v| {
            v["classes"][0]["allowedDecisionIds"] = json!(["not-a-receipt"]);
        }),
        ("duplicate cache identity", |v| {
            v["classes"][0]["allowed"].as_array_mut().unwrap().push(json!(START));
            let first = v["classes"][0]["allowedDecisionIds"][0].clone();
            v["classes"][0]["allowedDecisionIds"].as_array_mut().unwrap().push(first);
        }),
        ("extra contract fields", |v| {
            v["unknown"] = json!(true);
        }),
    ];
    for (name, mutate) in variants {
        let f = Fixture::new();
        let tallies = f.tallies();
        let decision = f.person(BotApprovalAnswer::Allow, false);
        tallies.record("bot:a", cal_key(), decision.clone(), None).await.unwrap();
        let mut document = f.document("bot:a");
        mutate(&mut document);
        let evidence = serde_json::to_string(&document).unwrap();
        std::fs::write(f.file_path("bot:a"), &evidence).unwrap();
        let error = f.tallies().record("bot:a", cal_key(), decision, None).await.unwrap_err();
        assert_unreadable(&error);
        assert_eq!(std::fs::read_to_string(f.file_path("bot:a")).unwrap(), evidence, "{name}");
    }
}

/// ts: a file or receipt lost after observation cannot become an empty ledger
#[tokio::test]
async fn a_file_or_receipt_lost_after_observation_cannot_become_an_empty_ledger() {
    for mode in ["file", "receipt"] {
        let f = Fixture::new();
        let tallies = f.tallies();
        let decision = f.person(BotApprovalAnswer::Allow, false);
        tallies.record("bot:a", cal_key(), decision.clone(), None).await.unwrap();
        if mode == "file" {
            std::fs::remove_file(f.file_path("bot:a")).unwrap();
        } else {
            let mut document = f.document("bot:a");
            document["decisions"] = json!([]);
            std::fs::write(f.file_path("bot:a"), serde_json::to_string(&document).unwrap()).unwrap();
        }
        let error = f.tallies().record("bot:a", cal_key(), decision, None).await.unwrap_err();
        assert_unreadable(&error);
        if mode == "file" {
            assert!(!f.file_path("bot:a").exists());
        }
    }
}

/// ts: an unreadable ledger path is preserved and blocks bookkeeping
#[tokio::test]
async fn an_unreadable_ledger_path_is_preserved_and_blocks_bookkeeping() {
    let f = Fixture::new();
    let tallies = f.tallies();
    std::fs::create_dir_all(f.file_path("bot:a")).unwrap();
    let error = tallies.record("bot:a", cal_key(), f.person(BotApprovalAnswer::Allow, false), None).await.unwrap_err();
    assert_unreadable(&error);
    assert!(std::fs::metadata(f.file_path("bot:a")).unwrap().is_dir());
    std::fs::remove_dir(f.file_path("bot:a")).unwrap();
    let error =
        f.tallies().record("bot:a", cal_key(), f.person(BotApprovalAnswer::Allow, false), None).await.unwrap_err();
    assert_unreadable(&error);
}

/// ts: forgetBot fences in-flight and queued writers and preserves other Bots and sibling files
#[tokio::test]
async fn forget_bot_fences_in_flight_and_queued_writers_and_preserves_other_bots_and_sibling_files() {
    let f = Fixture::new();
    let tallies = f.tallies();
    tallies.record("bot:a", cal_key(), f.person(BotApprovalAnswer::Allow, false), None).await.unwrap();
    tallies.record("bot:b", cal_key(), f.person(BotApprovalAnswer::Allow, false), None).await.unwrap();
    let sibling = f.file_path("bot:a").parent().unwrap().join("rules.json");
    std::fs::write(&sibling, "keep").unwrap();
    type Deletion =
        std::pin::Pin<Box<dyn std::future::Future<Output = aiden_bot_runtime::error::BotResult<()>> + Send>>;
    let pending: Arc<Mutex<Option<Deletion>>> = Arc::new(Mutex::new(None));
    let pending_clock = Arc::clone(&pending);
    let slot: Arc<Mutex<Option<aiden_bot_runtime::bot_approval_tallies::BotApprovalTallies>>> =
        Arc::new(Mutex::new(None));
    let slot_clock = Arc::clone(&slot);
    let dir = f.dir.clone();
    let racing_handle = create_bot_approval_tallies(
        move || dir.clone(),
        Some(Arc::new(move || {
            if let Some(racing) = slot_clock.lock().unwrap().clone() {
                let deletion = racing.forget_bot("bot:a");
                *pending_clock.lock().unwrap() = Some(deletion);
            }
            START
        })),
    );
    *slot.lock().unwrap() = Some(racing_handle.clone());
    let racing = racing_handle.clone();
    let active_entry = f.person(BotApprovalAnswer::Allow, false);
    let queued_entry = f.person(BotApprovalAnswer::Allow, false);
    let active = tokio::spawn(async move { racing.record("bot:a", cal_key(), active_entry, None).await });
    let queued_tallies = f.tallies();
    let queued = queued_tallies.record("bot:a", cal_key(), queued_entry, None);
    assert!(active.await.unwrap().is_err());
    assert!(queued.await.is_err());
    let deletion = pending.lock().unwrap().take().expect("deletion");
    deletion.await.unwrap();
    assert!(!f.file_path("bot:a").exists());
    assert_eq!(std::fs::read_to_string(&sibling).unwrap(), "keep");
    assert_eq!(f.document("bot:b")["decisions"].as_array().unwrap().len(), 1);
    let error =
        f.tallies().record("bot:a", cal_key(), f.person(BotApprovalAnswer::Allow, false), None).await.unwrap_err();
    let text = error.message().to_ascii_lowercase();
    assert!(text.contains("no longer exists") || text.contains("deleted"), "{text}");
    racing_handle.forget_bot("bot:a").await.unwrap();
}

/// ts: a hint counts the current approval beyond the 20-time display cache
#[tokio::test]
async fn a_hint_counts_the_current_approval_beyond_the_20_time_display_cache() {
    let f = Fixture::new();
    let tallies = f.tallies();
    for _ in 0..25 {
        f.allow_with(&tallies, cal_key()).await;
    }
    assert_eq!(tallies.nudge("bot:a", cal_key()).await.unwrap(), Some(20));
    let decision = f.person(BotApprovalAnswer::Allow, true);
    assert_eq!(tallies.record("bot:a", cal_key(), decision.clone(), None).await.unwrap(), result(true, Some(21)));
    assert_eq!(f.tallies().record("bot:a", cal_key(), decision, None).await.unwrap(), result(true, Some(21)));
    assert_eq!(f.tallies().nudge("bot:a", cal_key()).await.unwrap(), Some(20));
}

/// ts: non-person receipts leave class history unchanged and withdrawal cannot mint a decision
#[tokio::test]
async fn non_person_receipts_leave_class_history_unchanged_and_withdrawal_cannot_mint_a_decision() {
    let f = Fixture::new();
    let tallies = f.tallies();
    for _ in 0..3 {
        f.allow_with(&tallies, cal_key()).await;
    }
    let history = f.document("bot:a")["classes"].clone();
    f.at(20, 0);
    tallies
        .record("bot:a", cal_key(), f.person_entry(BotApprovalAnswer::Deny, true, BotApprovalSource::Expiry), None)
        .await
        .unwrap();
    tallies
        .record("bot:a", cal_key(), f.person_entry(BotApprovalAnswer::Allow, true, BotApprovalSource::AllowList), None)
        .await
        .unwrap();
    assert_eq!(f.document("bot:a")["classes"], history);
    let bytes = std::fs::read_to_string(f.file_path("bot:a")).unwrap();
    let mut invalid = f.person(BotApprovalAnswer::Allow, false);
    invalid.decision.id.clear();
    let error = tallies.record("bot:a", cal_key(), invalid, None).await.unwrap_err();
    assert!(error.message().to_ascii_lowercase().contains("invalid"), "{}", error.message());
    assert_eq!(std::fs::read_to_string(f.file_path("bot:a")).unwrap(), bytes);
    let missing = f.person(BotApprovalAnswer::Allow, false);
    assert_eq!(
        tallies.decision("bot:a", &missing.decision.id, &missing.decision.authorization_fingerprint).await.unwrap(),
        None
    );
}

/// ts: evidence changed between read and atomic publication is never overwritten
#[tokio::test]
async fn evidence_changed_between_read_and_atomic_publication_is_never_overwritten() {
    let f = Fixture::new();
    let tallies = f.tallies();
    tallies.record("bot:a", cal_key(), f.person(BotApprovalAnswer::Allow, false), None).await.unwrap();
    let evidence = "{\"decisions\":";
    let path = f.file_path("bot:a");
    let dir = f.dir.clone();
    let racing = create_bot_approval_tallies(
        move || dir.clone(),
        Some(Arc::new({
            let path = path.clone();
            move || {
                std::fs::write(&path, evidence).unwrap();
                START
            }
        })),
    );
    let error = racing.record("bot:a", cal_key(), f.person(BotApprovalAnswer::Allow, false), None).await.unwrap_err();
    assert_unreadable(&error);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), evidence);
    let leftovers: Vec<String> = std::fs::read_dir(path.parent().unwrap())
        .unwrap()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

/// ts: historical decidedAt preserves the original event and normal replay never substitutes a new clock
#[tokio::test]
async fn historical_decided_at_preserves_the_original_event_and_normal_replay_never_substitutes_a_new_clock() {
    let f = Fixture::new();
    let tallies = f.tallies();
    for _ in 0..3 {
        f.allow_with(&tallies, cal_key()).await;
    }
    f.at(3, 0);
    f.allow_with(&tallies, cal_key()).await;
    f.at(5, 0);
    let mut original = f.person(BotApprovalAnswer::AllowAlways, false);
    original.decided_at = Some(START + DAY);
    assert_eq!(tallies.record("bot:a", cal_key(), original.clone(), None).await.unwrap(), result(true, None));
    let history: Vec<i64> = f.document("bot:a")["classes"][0]["allowed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_i64().unwrap())
        .collect();
    assert_eq!(history, vec![START, START, START, START + DAY, START + 3 * DAY]);
    let bytes = std::fs::read_to_string(f.file_path("bot:a")).unwrap();
    let mut ordinary_replay = original.clone();
    ordinary_replay.decided_at = None;
    f.at(30, 0);
    assert_eq!(
        f.tallies().record("bot:a", cal_key(), ordinary_replay.clone(), None).await.unwrap(),
        result(true, None)
    );
    assert_eq!(f.tallies().record("bot:a", cal_key(), original.clone(), None).await.unwrap(), result(true, None));
    let mut changed_time = original.clone();
    changed_time.decided_at = Some(START + 2 * DAY);
    assert!(f.tallies().record("bot:a", cal_key(), changed_time, None).await.is_err());
    assert_eq!(std::fs::read_to_string(f.file_path("bot:a")).unwrap(), bytes);
    let mut changed_deny = ordinary_replay.clone();
    changed_deny.decision.answer = BotApprovalAnswer::Deny;
    assert!(f.tallies().record("bot:a", cal_key(), changed_deny, None).await.is_err());
    let mut changed_allow = ordinary_replay;
    changed_allow.decision.answer = BotApprovalAnswer::Allow;
    assert!(f.tallies().record("bot:a", cal_key(), changed_allow, None).await.is_err());
}

/// ts: published completion clears only history preceding the original Always and is durably idempotent
#[tokio::test]
async fn published_completion_clears_only_history_preceding_the_original_always_and_is_durably_idempotent() {
    let f = Fixture::new();
    let tallies = f.tallies();
    for _ in 0..3 {
        f.allow_with(&tallies, cal_key()).await;
    }
    tallies.record("bot:a", cal_key(), f.person(BotApprovalAnswer::Deny, false), None).await.unwrap();
    f.at(1, 0);
    let always = f.person(BotApprovalAnswer::AllowAlways, false);
    tallies.record("bot:a", cal_key(), always.clone(), None).await.unwrap();
    f.at(2, 0);
    f.allow_with(&tallies, cal_key()).await;
    f.allow_with(&tallies, cal_key()).await;
    f.at(3, 0);
    tallies
        .complete_publication(
            "bot:a",
            &always.decision.id,
            &always.decision.authorization_fingerprint,
            BotApprovalPublicationStatus::Published,
        )
        .await
        .unwrap();
    assert_eq!(f.tallies().nudge("bot:a", cal_key()).await.unwrap(), None);
    let allowed: Vec<i64> = f.document("bot:a")["classes"][0]["allowed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_i64().unwrap())
        .collect();
    assert_eq!(allowed, vec![START + 2 * DAY, START + 2 * DAY]);
    f.allow_with(&tallies, cal_key()).await;
    assert_eq!(f.tallies().nudge("bot:a", cal_key()).await.unwrap(), Some(3), "the third later approval offers again");
    f.at(4, 0);
    tallies.record("bot:a", cal_key(), f.person(BotApprovalAnswer::Deny, false), None).await.unwrap();
    let before = std::fs::read_to_string(f.file_path("bot:a")).unwrap();
    f.tallies()
        .complete_publication(
            "bot:a",
            &always.decision.id,
            &always.decision.authorization_fingerprint,
            BotApprovalPublicationStatus::Published,
        )
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(f.file_path("bot:a")).unwrap(), before);
    assert_eq!(tallies.nudge("bot:a", cal_key()).await.unwrap(), None);
    assert_eq!(f.tallies().record("bot:a", cal_key(), always, None).await.unwrap(), result(true, None));
}

/// ts: revoked completion grants nothing and cannot later clear history as a publication
#[tokio::test]
async fn revoked_completion_grants_nothing_and_cannot_later_clear_history_as_a_publication() {
    let f = Fixture::new();
    let tallies = f.tallies();
    for _ in 0..3 {
        f.allow_with(&tallies, cal_key()).await;
    }
    f.at(1, 0);
    let always = f.person(BotApprovalAnswer::AllowAlways, false);
    tallies.record("bot:a", cal_key(), always.clone(), None).await.unwrap();
    tallies
        .complete_publication(
            "bot:a",
            &always.decision.id,
            &always.decision.authorization_fingerprint,
            BotApprovalPublicationStatus::Revoked,
        )
        .await
        .unwrap();
    assert_eq!(tallies.nudge("bot:a", cal_key()).await.unwrap(), Some(4));
    let bytes = std::fs::read_to_string(f.file_path("bot:a")).unwrap();
    f.tallies()
        .complete_publication(
            "bot:a",
            &always.decision.id,
            &always.decision.authorization_fingerprint,
            BotApprovalPublicationStatus::Revoked,
        )
        .await
        .unwrap();
    f.tallies()
        .complete_publication(
            "bot:a",
            &always.decision.id,
            &always.decision.authorization_fingerprint,
            BotApprovalPublicationStatus::Published,
        )
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(f.file_path("bot:a")).unwrap(),
        bytes,
        "the first terminal publication outcome wins"
    );
    assert_eq!(tallies.nudge("bot:a", cal_key()).await.unwrap(), Some(4));
    assert!(
        tallies
            .complete_publication("bot:a", &always.decision.id, "changed", BotApprovalPublicationStatus::Published)
            .await
            .is_err()
    );
    assert!(
        tallies
            .complete_publication("bot:a", "unknown", "fingerprint", BotApprovalPublicationStatus::Published)
            .await
            .is_err()
    );
    let once = f.person(BotApprovalAnswer::Allow, false);
    tallies.record("bot:a", cal_key(), once.clone(), None).await.unwrap();
    assert!(
        tallies
            .complete_publication(
                "bot:a",
                &once.decision.id,
                &once.decision.authorization_fingerprint,
                BotApprovalPublicationStatus::Published
            )
            .await
            .is_err()
    );
}

/// ts: publication retains all ambiguous equal-time approvals and denials
#[tokio::test]
async fn publication_retains_all_ambiguous_equal_time_approvals_and_denials() {
    let f = Fixture::new();
    let tallies = f.tallies();
    for _ in 0..3 {
        f.allow_with(&tallies, cal_key()).await;
    }
    let always = f.person(BotApprovalAnswer::AllowAlways, false);
    tallies.record("bot:a", cal_key(), always.clone(), None).await.unwrap();
    f.allow_with(&tallies, cal_key()).await;
    tallies.record("bot:a", cal_key(), f.person(BotApprovalAnswer::Deny, false), None).await.unwrap();
    tallies
        .complete_publication(
            "bot:a",
            &always.decision.id,
            &always.decision.authorization_fingerprint,
            BotApprovalPublicationStatus::Published,
        )
        .await
        .unwrap();
    let allowed: Vec<i64> = f.document("bot:a")["classes"][0]["allowed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_i64().unwrap())
        .collect();
    assert_eq!(allowed, vec![START, START, START, START], "only the exact publishing receipt is removed");
    assert_eq!(tallies.nudge("bot:a", cal_key()).await.unwrap(), None);
}

/// ts: delayed original completions and decisions cannot erase or resurrect history across a newer publication
#[tokio::test]
async fn delayed_original_completions_and_decisions_cannot_erase_or_resurrect_history_across_a_newer_publication() {
    let f = Fixture::new();
    let tallies = f.tallies();
    f.allow_with(&tallies, cal_key()).await;
    f.at(2, 0);
    let latest = f.person(BotApprovalAnswer::AllowAlways, false);
    tallies.record("bot:a", cal_key(), latest.clone(), None).await.unwrap();
    tallies
        .complete_publication(
            "bot:a",
            &latest.decision.id,
            &latest.decision.authorization_fingerprint,
            BotApprovalPublicationStatus::Published,
        )
        .await
        .unwrap();
    f.at(3, 0);
    for _ in 0..3 {
        f.allow_with(&tallies, cal_key()).await;
    }
    let mut recovered_deny = f.person(BotApprovalAnswer::Deny, false);
    recovered_deny.decided_at = Some(START + DAY);
    tallies.record("bot:a", cal_key(), recovered_deny, None).await.unwrap();
    assert_eq!(
        f.tallies().nudge("bot:a", cal_key()).await.unwrap(),
        Some(3),
        "a recovered denial before the completed grant stays cleared"
    );
    let mut old_always = f.person(BotApprovalAnswer::AllowAlways, false);
    old_always.decided_at = Some(START + DAY);
    tallies.record("bot:a", cal_key(), old_always.clone(), None).await.unwrap();
    f.tallies()
        .complete_publication(
            "bot:a",
            &old_always.decision.id,
            &old_always.decision.authorization_fingerprint,
            BotApprovalPublicationStatus::Published,
        )
        .await
        .unwrap();
    assert_eq!(f.tallies().nudge("bot:a", cal_key()).await.unwrap(), Some(3));
    let allowed: Vec<i64> = f.document("bot:a")["classes"][0]["allowed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_i64().unwrap())
        .collect();
    assert_eq!(allowed, vec![START + 3 * DAY, START + 3 * DAY, START + 3 * DAY]);
}

/// ts: publication resets preserve the original weekly hint entitlement
#[tokio::test]
async fn publication_resets_preserve_the_original_weekly_hint_entitlement() {
    let f = Fixture::new();
    let tallies = f.tallies();
    for _ in 0..3 {
        f.allow_with(&tallies, cal_key()).await;
    }
    let hint = f.person(BotApprovalAnswer::Allow, true);
    tallies.record("bot:a", cal_key(), hint.clone(), None).await.unwrap();
    f.at(1, 0);
    let always = f.person(BotApprovalAnswer::AllowAlways, false);
    tallies.record("bot:a", cal_key(), always.clone(), None).await.unwrap();
    tallies
        .complete_publication(
            "bot:a",
            &always.decision.id,
            &always.decision.authorization_fingerprint,
            BotApprovalPublicationStatus::Published,
        )
        .await
        .unwrap();
    f.at(2, 0);
    for _ in 0..3 {
        f.allow_with(&tallies, cal_key()).await;
    }
    assert_eq!(
        tallies.record("bot:a", cal_key(), f.person(BotApprovalAnswer::Allow, true), None).await.unwrap(),
        result(true, None)
    );
    assert_eq!(f.tallies().record("bot:a", cal_key(), hint, None).await.unwrap(), result(true, Some(4)));
    f.at(7, 0);
    assert_eq!(
        f.tallies().record("bot:a", cal_key(), f.person(BotApprovalAnswer::Allow, true), None).await.unwrap(),
        result(true, Some(5))
    );
}

/// ts: published Always does not make two later Once approvals nudge; the third does
#[tokio::test]
async fn published_always_does_not_make_two_later_once_approvals_nudge_the_third_does() {
    let f = Fixture::new();
    let tallies = f.tallies();
    let always = f.person(BotApprovalAnswer::AllowAlways, false);
    let immutable_result = tallies.record("bot:a", cal_key(), always.clone(), None).await.unwrap();
    tallies
        .complete_publication(
            "bot:a",
            &always.decision.id,
            &always.decision.authorization_fingerprint,
            BotApprovalPublicationStatus::Published,
        )
        .await
        .unwrap();
    f.at(1, 0);
    f.allow_with(&tallies, cal_key()).await;
    f.at(2, 0);
    f.allow_with(&tallies, cal_key()).await;
    assert_eq!(f.tallies().nudge("bot:a", cal_key()).await.unwrap(), None);
    assert_eq!(f.tallies().record("bot:a", cal_key(), always.clone(), None).await.unwrap(), immutable_result);
    f.tallies()
        .complete_publication(
            "bot:a",
            &always.decision.id,
            &always.decision.authorization_fingerprint,
            BotApprovalPublicationStatus::Published,
        )
        .await
        .unwrap();
    assert_eq!(tallies.nudge("bot:a", cal_key()).await.unwrap(), None, "replay cannot restore its own counted event");
    f.at(3, 0);
    f.allow_with(&tallies, cal_key()).await;
    assert_eq!(f.tallies().nudge("bot:a", cal_key()).await.unwrap(), Some(3));
}

/// ts: historical Always completion excludes itself without losing later Once history
#[tokio::test]
async fn historical_always_completion_excludes_itself_without_losing_later_once_history() {
    let f = Fixture::new();
    let tallies = f.tallies();
    f.allow_with(&tallies, cal_key()).await;
    f.at(2, 0);
    f.allow_with(&tallies, cal_key()).await;
    f.at(5, 0);
    let mut original = f.person(BotApprovalAnswer::AllowAlways, false);
    original.decided_at = Some(START + DAY);
    tallies.record("bot:a", cal_key(), original.clone(), None).await.unwrap();
    tallies
        .complete_publication(
            "bot:a",
            &original.decision.id,
            &original.decision.authorization_fingerprint,
            BotApprovalPublicationStatus::Published,
        )
        .await
        .unwrap();
    f.at(6, 0);
    f.allow_with(&tallies, cal_key()).await;
    assert_eq!(f.tallies().nudge("bot:a", cal_key()).await.unwrap(), None);
    let mut replay = original.clone();
    replay.decided_at = None;
    assert_eq!(f.tallies().record("bot:a", cal_key(), replay, None).await.unwrap(), result(true, None));
    f.tallies()
        .complete_publication(
            "bot:a",
            &original.decision.id,
            &original.decision.authorization_fingerprint,
            BotApprovalPublicationStatus::Published,
        )
        .await
        .unwrap();
    f.at(7, 0);
    f.allow_with(&tallies, cal_key()).await;
    assert_eq!(f.tallies().nudge("bot:a", cal_key()).await.unwrap(), Some(3));
}

/// ts: published identity filtering handles an older cached publication without restoring its own event
#[tokio::test]
async fn published_identity_filtering_handles_an_older_cached_publication_without_restoring_its_own_event() {
    let f = Fixture::new();
    let tallies = f.tallies();
    let always = f.person(BotApprovalAnswer::AllowAlways, false);
    tallies.record("bot:a", cal_key(), always.clone(), None).await.unwrap();
    tallies
        .complete_publication(
            "bot:a",
            &always.decision.id,
            &always.decision.authorization_fingerprint,
            BotApprovalPublicationStatus::Published,
        )
        .await
        .unwrap();
    f.at(1, 0);
    let first = f.person(BotApprovalAnswer::Allow, false);
    tallies.record("bot:a", cal_key(), first.clone(), None).await.unwrap();
    f.at(2, 0);
    let second = f.person(BotApprovalAnswer::Allow, false);
    tallies.record("bot:a", cal_key(), second.clone(), None).await.unwrap();
    let mut document = f.document("bot:a");
    document["classes"][0]["allowed"] = json!([START, START + DAY, START + 2 * DAY]);
    document["classes"][0]["allowedDecisionIds"] = json!([always.decision.id, first.decision.id, second.decision.id]);
    std::fs::write(f.file_path("bot:a"), serde_json::to_string(&document).unwrap()).unwrap();
    assert_eq!(f.tallies().nudge("bot:a", cal_key()).await.unwrap(), None);
    assert_eq!(f.tallies().record("bot:a", cal_key(), always.clone(), None).await.unwrap(), result(true, None));
    f.tallies()
        .complete_publication(
            "bot:a",
            &always.decision.id,
            &always.decision.authorization_fingerprint,
            BotApprovalPublicationStatus::Published,
        )
        .await
        .unwrap();
    assert_eq!(f.tallies().nudge("bot:a", cal_key()).await.unwrap(), None);
    f.at(3, 0);
    let third = f.person(BotApprovalAnswer::Allow, false);
    tallies.record("bot:a", cal_key(), third.clone(), None).await.unwrap();
    assert_eq!(f.tallies().nudge("bot:a", cal_key()).await.unwrap(), Some(3));
    assert_eq!(
        f.document("bot:a")["classes"][0]["allowedDecisionIds"],
        json!([first.decision.id, second.decision.id, third.decision.id])
    );
}

/// ts: publication never subtracts another equal-time event when its own event fell out of the 20-time cache
#[tokio::test]
async fn publication_never_subtracts_another_equal_time_event_when_its_own_event_fell_out_of_the_20_time_cache() {
    let f = Fixture::new();
    let tallies = f.tallies();
    let always = f.person(BotApprovalAnswer::AllowAlways, false);
    tallies.record("bot:a", cal_key(), always.clone(), None).await.unwrap();
    for _ in 0..25 {
        f.allow_with(&tallies, cal_key()).await;
    }
    tallies
        .complete_publication(
            "bot:a",
            &always.decision.id,
            &always.decision.authorization_fingerprint,
            BotApprovalPublicationStatus::Published,
        )
        .await
        .unwrap();
    assert_eq!(f.tallies().nudge("bot:a", cal_key()).await.unwrap(), Some(20));
    assert_eq!(f.document("bot:a")["classes"][0]["allowed"].as_array().unwrap().len(), 20);
}

/// ts: published receipt replay cannot reintroduce its count after class forget or eviction
#[tokio::test]
async fn published_receipt_replay_cannot_reintroduce_its_count_after_class_forget_or_eviction() {
    for mode in ["forget", "evict"] {
        let f = Fixture::new();
        let tallies = f.tallies();
        let always = f.person(BotApprovalAnswer::AllowAlways, false);
        tallies.record("bot:a", cal_key(), always.clone(), None).await.unwrap();
        tallies
            .complete_publication(
                "bot:a",
                &always.decision.id,
                &always.decision.authorization_fingerprint,
                BotApprovalPublicationStatus::Published,
            )
            .await
            .unwrap();
        if mode == "forget" {
            tallies.forget("bot:a", cal_key()).await.unwrap();
        } else {
            for index in 0..100 {
                let key = BotApprovalTallyKey::Target(BotApprovalRuleTarget::Connection {
                    server_id: "gcal".to_owned(),
                    tool: format!("other{index}"),
                });
                f.allow_with(&tallies, key).await;
            }
        }
        assert_eq!(f.tallies().record("bot:a", cal_key(), always.clone(), None).await.unwrap(), result(true, None));
        f.tallies()
            .complete_publication(
                "bot:a",
                &always.decision.id,
                &always.decision.authorization_fingerprint,
                BotApprovalPublicationStatus::Published,
            )
            .await
            .unwrap();
        f.at(1, 0);
        f.allow_with(&tallies, cal_key()).await;
        f.allow_with(&tallies, cal_key()).await;
        assert_eq!(tallies.nudge("bot:a", cal_key()).await.unwrap(), None);
        f.allow_with(&tallies, cal_key()).await;
        assert_eq!(f.tallies().nudge("bot:a", cal_key()).await.unwrap(), Some(3));
    }
}

fn publication_context() -> BotApprovalPublicationContext {
    BotApprovalPublicationContext {
        consent_revision: "a".repeat(64),
        label: "Google Calendar · Create event".to_owned(),
        title: "Create event".to_owned(),
    }
}

fn site_target() -> BotApprovalRuleTarget {
    BotApprovalRuleTarget::Site {
        host: "amazon.com".to_owned(),
        action: aiden_shared::tool_approval_scope::BotApprovalSiteAction::Click,
    }
}

/// ts: publication context is captured immutably and survives reopen and connection rename
#[tokio::test]
async fn publication_context_is_captured_immutably_and_survives_reopen_and_connection_rename() {
    let f = Fixture::new();
    let tallies = f.tallies();
    let decision = f.person(BotApprovalAnswer::AllowAlways, true);
    let mut entry = decision.clone();
    entry.publication_context = Some(publication_context());
    tallies.record("bot:a", cal_key(), entry.clone(), None).await.unwrap();
    let expected = aiden_bot_runtime::bot_approval_tallies::BotApprovalPublicationRecord {
        decision: decision.decision.clone(),
        target: connection(),
        offered: true,
        decided_at: START,
        context: publication_context(),
        status: BotApprovalPublicationStatus::Pending,
    };
    let stored = f
        .tallies()
        .publication("bot:a", &decision.decision.id, &decision.decision.authorization_fingerprint)
        .await
        .unwrap();
    assert_eq!(stored, Some(expected.clone()));
    let mut cloned = stored.unwrap();
    cloned.context.title = "Mutated return value".to_owned();
    cloned.target = site_target();
    assert_eq!(
        f.tallies()
            .publication("bot:a", &decision.decision.id, &decision.decision.authorization_fingerprint)
            .await
            .unwrap(),
        Some(expected)
    );
    let before = std::fs::read_to_string(f.file_path("bot:a")).unwrap();
    assert_eq!(f.tallies().record("bot:a", cal_key(), decision.clone(), None).await.unwrap(), result(true, None));
    let mut with_same = decision.clone();
    with_same.publication_context = Some(publication_context());
    assert_eq!(f.tallies().record("bot:a", cal_key(), with_same, None).await.unwrap(), result(true, None));
    let mut different = decision;
    different.publication_context =
        Some(BotApprovalPublicationContext { label: "Renamed calendar".to_owned(), ..publication_context() });
    let error = f.tallies().record("bot:a", cal_key(), different, None).await.unwrap_err();
    let text = error.message().to_ascii_lowercase();
    assert!(text.contains("context") || text.contains("changed") || text.contains("conflict"), "{text}");
    assert_eq!(std::fs::read_to_string(f.file_path("bot:a")).unwrap(), before);
}

/// ts: pending publication reads never count, grant or invent legacy context
#[tokio::test]
async fn pending_publication_reads_never_count_grant_or_invent_legacy_context() {
    let f = Fixture::new();
    let tallies = f.tallies();
    let connection_decision = f.person(BotApprovalAnswer::AllowAlways, false);
    let site_decision = f.person(BotApprovalAnswer::AllowAlways, true);
    let legacy = f.person(BotApprovalAnswer::AllowAlways, false);
    let mut connection_entry = connection_decision.clone();
    connection_entry.publication_context = Some(publication_context());
    tallies.record("bot:a", cal_key(), connection_entry, None).await.unwrap();
    let mut site_entry = site_decision.clone();
    site_entry.publication_context = Some(BotApprovalPublicationContext {
        label: "Click on amazon.com".to_owned(),
        title: "amazon.com".to_owned(),
        ..publication_context()
    });
    tallies.record("bot:a", BotApprovalTallyKey::Target(site_target()), site_entry, None).await.unwrap();
    tallies.record("bot:a", folder_key("/Users/p/Taxes"), legacy.clone(), None).await.unwrap();
    f.allow_with(&tallies, cal_key()).await;
    let bytes = std::fs::read_to_string(f.file_path("bot:a")).unwrap();
    let pending = f.tallies().pending_publications("bot:a").await.unwrap();
    let summary: Vec<(String, &str, BotApprovalPublicationStatus)> = pending
        .iter()
        .map(|record| {
            let kind = match record.target {
                BotApprovalRuleTarget::Connection { .. } => "connection",
                BotApprovalRuleTarget::Site { .. } => "site",
            };
            (record.decision.id.clone(), kind, record.status)
        })
        .collect();
    assert_eq!(
        summary,
        vec![
            (connection_decision.decision.id.clone(), "connection", BotApprovalPublicationStatus::Pending),
            (site_decision.decision.id.clone(), "site", BotApprovalPublicationStatus::Pending),
        ]
    );
    assert_eq!(
        f.tallies()
            .publication("bot:a", &legacy.decision.id, &legacy.decision.authorization_fingerprint)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        f.tallies()
            .decision("bot:a", &legacy.decision.id, &legacy.decision.authorization_fingerprint)
            .await
            .unwrap()
            .map(|decision| decision.answer),
        Some(BotApprovalAnswer::AllowAlways)
    );
    assert_eq!(tallies.publication("bot:a", &connection_decision.decision.id, "changed").await.unwrap(), None);
    assert_eq!(tallies.publication("bot:a", "unknown", "fingerprint").await.unwrap(), None);
    assert_eq!(std::fs::read_to_string(f.file_path("bot:a")).unwrap(), bytes);
    tallies
        .complete_publication(
            "bot:a",
            &connection_decision.decision.id,
            &connection_decision.decision.authorization_fingerprint,
            BotApprovalPublicationStatus::Published,
        )
        .await
        .unwrap();
    tallies
        .complete_publication(
            "bot:a",
            &site_decision.decision.id,
            &site_decision.decision.authorization_fingerprint,
            BotApprovalPublicationStatus::Revoked,
        )
        .await
        .unwrap();
    assert_eq!(
        f.tallies()
            .publication(
                "bot:a",
                &connection_decision.decision.id,
                &connection_decision.decision.authorization_fingerprint
            )
            .await
            .unwrap()
            .map(|record| record.status),
        Some(BotApprovalPublicationStatus::Published)
    );
    assert_eq!(
        f.tallies()
            .publication("bot:a", &site_decision.decision.id, &site_decision.decision.authorization_fingerprint)
            .await
            .unwrap()
            .map(|record| record.status),
        Some(BotApprovalPublicationStatus::Revoked)
    );
    assert!(f.tallies().pending_publications("bot:a").await.unwrap().is_empty());
}

/// ts: legacy connection decisions stay acknowledgeable but cannot acquire new publication context
#[tokio::test]
async fn legacy_connection_decisions_stay_acknowledgeable_but_cannot_acquire_new_publication_context() {
    let f = Fixture::new();
    let tallies = f.tallies();
    let legacy = f.person(BotApprovalAnswer::AllowAlways, false);
    tallies.record("bot:a", cal_key(), legacy.clone(), None).await.unwrap();
    assert_eq!(f.tallies().record("bot:a", cal_key(), legacy.clone(), None).await.unwrap(), result(true, None));
    assert_eq!(
        f.tallies()
            .decision("bot:a", &legacy.decision.id, &legacy.decision.authorization_fingerprint)
            .await
            .unwrap()
            .map(|decision| decision.answer),
        Some(BotApprovalAnswer::AllowAlways)
    );
    assert_eq!(
        f.tallies()
            .publication("bot:a", &legacy.decision.id, &legacy.decision.authorization_fingerprint)
            .await
            .unwrap(),
        None
    );
    assert!(f.tallies().pending_publications("bot:a").await.unwrap().is_empty());
    let mut changed = legacy;
    changed.publication_context = Some(publication_context());
    let error = tallies.record("bot:a", cal_key(), changed, None).await.unwrap_err();
    let text = error.message().to_ascii_lowercase();
    assert!(text.contains("context") || text.contains("changed") || text.contains("conflict"), "{text}");
}

/// ts: publication context is allowed only on person Always connection/site decisions and has strict safe display fields
#[tokio::test]
async fn publication_context_is_allowed_only_on_person_always_connection_site_decisions_and_has_strict_safe_display_fields()
 {
    let f = Fixture::new();
    let tallies = f.tallies();
    let decision = f.person(BotApprovalAnswer::AllowAlways, false);
    let contexts = [
        BotApprovalPublicationContext { consent_revision: "not-a-digest".to_owned(), ..publication_context() },
        BotApprovalPublicationContext { label: "x".repeat(201), ..publication_context() },
        BotApprovalPublicationContext { title: "two  spaces".to_owned(), ..publication_context() },
        BotApprovalPublicationContext { label: " Calendar".to_owned(), ..publication_context() },
        BotApprovalPublicationContext { title: "Create\u{202e}event".to_owned(), ..publication_context() },
        BotApprovalPublicationContext { label: "https://owner.example/private".to_owned(), ..publication_context() },
        BotApprovalPublicationContext { title: String::new(), ..publication_context() },
    ];
    for context in contexts {
        let mut entry = decision.clone();
        entry.publication_context = Some(context);
        let error = tallies.record("bot:a", cal_key(), entry, None).await.unwrap_err();
        let text = error.message().to_ascii_lowercase();
        assert!(text.contains("context") || text.contains("publication"), "{text}");
    }
    let mut folder_entry = decision.clone();
    folder_entry.publication_context = Some(publication_context());
    let error = tallies.record("bot:a", folder_key("/Users/p/Taxes"), folder_entry, None).await.unwrap_err();
    assert!(
        error.message().to_ascii_lowercase().contains("context")
            || error.message().to_ascii_lowercase().contains("publication")
    );
    let mut once = f.person(BotApprovalAnswer::Allow, false);
    once.publication_context = Some(publication_context());
    assert!(tallies.record("bot:a", cal_key(), once, None).await.is_err());
    let mut non_person = decision;
    non_person.decision.source = BotApprovalSource::AllowList;
    non_person.publication_context = Some(publication_context());
    assert!(tallies.record("bot:a", cal_key(), non_person, None).await.is_err());
    assert!(!f.file_path("bot:a").exists());
}

/// ts: changed or missing observed publication context fails closed and preserves evidence
#[tokio::test]
async fn changed_or_missing_observed_publication_context_fails_closed_and_preserves_evidence() {
    for variant in ["rename", "missing", "malformed"] {
        let f = Fixture::new();
        let tallies = f.tallies();
        let decision = f.person(BotApprovalAnswer::AllowAlways, false);
        let mut entry = decision;
        entry.publication_context = Some(publication_context());
        tallies.record("bot:a", cal_key(), entry, None).await.unwrap();
        let mut document = f.document("bot:a");
        if variant == "missing" {
            document["decisions"][0].as_object_mut().unwrap().remove("publicationContext");
        } else {
            document["decisions"][0]["publicationContext"]["label"] =
                json!(if variant == "rename" { "Valid but different label" } else { "bad\nlabel" });
        }
        let evidence = serde_json::to_string(&document).unwrap();
        std::fs::write(f.file_path("bot:a"), &evidence).unwrap();
        let error = f.tallies().pending_publications("bot:a").await.unwrap_err();
        assert_unreadable(&error);
        assert_eq!(std::fs::read_to_string(f.file_path("bot:a")).unwrap(), evidence);
    }
}

/// ts: committed publication recovery preserves context and never resets a later denial twice
#[tokio::test]
async fn committed_publication_recovery_preserves_context_and_never_resets_a_later_denial_twice() {
    let f = Fixture::new();
    let tallies = f.tallies();
    for _ in 0..3 {
        f.allow_with(&tallies, cal_key()).await;
    }
    f.at(1, 0);
    let always = f.person(BotApprovalAnswer::AllowAlways, false);
    let mut entry = always.clone();
    entry.publication_context = Some(publication_context());
    tallies.record("bot:a", cal_key(), entry, None).await.unwrap();
    assert_eq!(f.tallies().pending_publications("bot:a").await.unwrap().len(), 1);
    f.tallies()
        .complete_publication(
            "bot:a",
            &always.decision.id,
            &always.decision.authorization_fingerprint,
            BotApprovalPublicationStatus::Published,
        )
        .await
        .unwrap();
    f.at(2, 0);
    tallies.record("bot:a", cal_key(), f.person(BotApprovalAnswer::Deny, false), None).await.unwrap();
    f.tallies()
        .complete_publication(
            "bot:a",
            &always.decision.id,
            &always.decision.authorization_fingerprint,
            BotApprovalPublicationStatus::Published,
        )
        .await
        .unwrap();
    assert_eq!(tallies.nudge("bot:a", cal_key()).await.unwrap(), None);
    assert_eq!(f.tallies().record("bot:a", cal_key(), always.clone(), None).await.unwrap(), result(true, None));
    assert_eq!(
        f.tallies()
            .publication("bot:a", &always.decision.id, &always.decision.authorization_fingerprint)
            .await
            .unwrap()
            .map(|record| record.context),
        Some(publication_context())
    );
    assert!(f.tallies().pending_publications("bot:a").await.unwrap().is_empty());
}

/// ts: publication queries and context writes respect the shared deletion fence
#[tokio::test]
async fn publication_queries_and_context_writes_respect_the_shared_deletion_fence() {
    let f = Fixture::new();
    let tallies = f.tallies();
    let mut bot_b = f.person(BotApprovalAnswer::AllowAlways, false);
    bot_b.publication_context = Some(publication_context());
    tallies.record("bot:b", cal_key(), bot_b, None).await.unwrap();
    let mut bot_a = f.person(BotApprovalAnswer::AllowAlways, false);
    bot_a.publication_context = Some(publication_context());
    let pending = tokio::spawn({
        let tallies = tallies.clone();
        async move { tallies.record("bot:a", cal_key(), bot_a, None).await }
    });
    let deleted = f.tallies().forget_bot("bot:a");
    let error = pending.await.unwrap().unwrap_err();
    assert!(error.message().to_ascii_lowercase().contains("no longer exists"), "{}", error.message());
    deleted.await.unwrap();
    let error = f.tallies().pending_publications("bot:a").await.unwrap_err();
    assert!(error.message().to_ascii_lowercase().contains("no longer exists"), "{}", error.message());
    assert_eq!(f.tallies().pending_publications("bot:b").await.unwrap().len(), 1);
    assert!(!f.file_path("bot:a").exists());
}

/// ts: folder history refuses NUL, relative, noncanonical, root and oversized UTF-8 identities without creating a ledger
#[tokio::test]
async fn folder_history_refuses_nul_relative_noncanonical_root_and_oversized_utf8_identities_without_creating_a_ledger()
{
    let f = Fixture::new();
    let tallies = f.tallies();
    let oversized = format!("/{}", "é".repeat(2048));
    for folder in ["/bad\0folder", "relative", "/", "/first/../second", oversized.as_str()] {
        let error = tallies
            .record("bot:a", folder_key(folder), f.person(BotApprovalAnswer::Allow, false), None)
            .await
            .unwrap_err();
        assert!(error.message().to_ascii_lowercase().contains("tally class"), "{folder:?}: {}", error.message());
    }
    assert!(!f.file_path("bot:a").exists());
}

struct UncertainAckStore {
    inner: MemoryRulesStore,
    uncertain: std::sync::atomic::AtomicBool,
}

impl aiden_approvals::rules::RulesStore for UncertainAckStore {
    fn load(&self) -> Result<aiden_approvals::rules::ToolApprovalRulesDocument, aiden_approvals::rules::RulesError> {
        self.inner.load()
    }

    fn update(
        &self,
        mutation: aiden_approvals::rules::RulesMutation<'_>,
    ) -> Result<(), aiden_approvals::rules::RulesError> {
        let result = self.inner.update(mutation);
        if result.is_ok() && self.uncertain.swap(false, std::sync::atomic::Ordering::SeqCst) {
            return Err(aiden_approvals::rules::RulesError::Message(
                "Acknowledgement lost after the book committed".to_owned(),
            ));
        }
        result
    }
}

/// ts: real book commit with a lost acknowledgement reconciles the pending tally without regrant or a second reset
#[tokio::test]
async fn real_book_commit_with_a_lost_acknowledgement_reconciles_the_pending_tally_without_regrant_or_a_second_reset() {
    let f = Fixture::new();
    let tallies = f.tallies();
    let store = Arc::new(UncertainAckStore {
        inner: MemoryRulesStore::new(empty_tool_approval_rules_document()),
        uncertain: std::sync::atomic::AtomicBool::new(true),
    });
    let rules = ToolApprovalRuleBook::new(store, Some(Arc::new(|| START + DAY)), None, Some(Arc::new(|_| true)));
    for _ in 0..3 {
        f.allow_with(&tallies, cal_key()).await;
    }
    f.at(1, 0);
    let always = f.person(BotApprovalAnswer::AllowAlways, true);
    let context = BotApprovalPublicationContext {
        consent_revision: rules.bot_consent_revision("bot:a", &connection()).unwrap(),
        ..publication_context()
    };
    let mut entry = always.clone();
    entry.publication_context = Some(context.clone());
    tallies.record("bot:a", cal_key(), entry, None).await.unwrap();
    let pending = f.tallies().pending_publications("bot:a").await.unwrap().remove(0);
    assert_eq!(rules.bot_grant_operation("bot:a", &pending.decision.id).unwrap(), None);
    assert!(rules.list_bot(None).unwrap().is_empty(), "pending entitlement reads install no authority");
    let guards = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let guards_c = Arc::clone(&guards);
    let error = rules
        .grant_bot(
            "bot:a",
            &pending.target,
            &pending.context.label,
            &pending.decision.id,
            Some(aiden_approvals::rules::BotPublication {
                expected_consent_revision: Some(pending.context.consent_revision.clone()),
                validate_publication: Some(Box::new(move || {
                    guards_c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    Ok(())
                })),
            }),
        )
        .unwrap_err();
    assert!(error.to_string().contains("Acknowledgement lost"), "{error}");
    assert_eq!(f.tallies().pending_publications("bot:a").await.unwrap().len(), 1);
    f.at(2, 0);
    tallies.record("bot:a", cal_key(), f.person(BotApprovalAnswer::Deny, false), None).await.unwrap();
    let committed = rules.bot_grant_operation("bot:a", &always.decision.id).unwrap().expect("committed operation");
    assert_eq!(committed.status, aiden_approvals::rules::OperationStatus::Published);
    let status = BotApprovalPublicationStatus::parse(committed.status.as_str()).unwrap();
    f.tallies()
        .complete_publication("bot:a", &always.decision.id, &always.decision.authorization_fingerprint, status)
        .await
        .unwrap();
    f.tallies()
        .complete_publication("bot:a", &always.decision.id, &always.decision.authorization_fingerprint, status)
        .await
        .unwrap();
    assert_eq!(f.tallies().record("bot:a", cal_key(), always.clone(), None).await.unwrap(), result(true, None));
    assert_eq!(
        tallies.nudge("bot:a", cal_key()).await.unwrap(),
        None,
        "the later denial survives acknowledgement recovery"
    );
    let rule_id = rules.list_bot(Some("bot:a")).unwrap()[0].id.clone();
    assert!(rules.revoke_bot("bot:a", &rule_id).unwrap());
    let removed = rules.bot_grant_operation("bot:a", &always.decision.id).unwrap().expect("revoked operation");
    assert_eq!(removed.status, aiden_approvals::rules::OperationStatus::Revoked);
    let revoked_status = BotApprovalPublicationStatus::parse(removed.status.as_str()).unwrap();
    f.tallies()
        .complete_publication("bot:a", &always.decision.id, &always.decision.authorization_fingerprint, revoked_status)
        .await
        .unwrap();
    assert!(rules.list_bot(Some("bot:a")).unwrap().is_empty());
    assert!(f.tallies().pending_publications("bot:a").await.unwrap().is_empty());
    assert_eq!(tallies.nudge("bot:a", cal_key()).await.unwrap(), None);
    assert_eq!(
        guards.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "historical reconciliation never calls the first-publication guard again"
    );
}
