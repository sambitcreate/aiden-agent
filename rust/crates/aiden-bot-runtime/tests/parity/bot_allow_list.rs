//! port-of: main/services/bot-runtime/bot-allow-list.test.ts

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_approvals::rules::{
    BotApprovalRule, BotGrantResult, MemoryRulesStore, RulesError, RulesMutation, RulesStore, ToolApprovalRuleBook,
    ToolApprovalRulesDocument, empty_tool_approval_rules_document,
};
use aiden_bot_runtime::bot_allow_list::{
    BotAllowList, BotAllowListDeps, BotAllowOffer, BotAllowedEntry, BotApprovalSettlement,
    BotApprovalSettlementContext, BotApprovalSettlementInput, BotFolderApprovalInput, BotFolderApprovalReceipt,
    FolderAnswer, create_bot_allow_list, reconcile_bot_allow_list_history,
};
use aiden_bot_runtime::bot_approval_tallies::{
    BOT_APPROVAL_TALLIES_FILE, BotApprovalAnswer, BotApprovalDecision, BotApprovalDecisionEntry,
    BotApprovalHintContext, BotApprovalPublicationStatus, BotApprovalSource, BotApprovalTallies, BotApprovalTallyKey,
    bot_approval_nudge_hint, create_bot_approval_tallies,
};
use aiden_bot_runtime::bot_approvals::{
    AssertCurrent, BotAllowListRelease, BotApprovalAllowList, BotApprovalOffer, BotApprovalRequest,
    BotApprovalRequirements, BotApprovalRuleRemember, BotApprovals, BotApprovalsOptions, PrepareAllowListRelease,
    create_bot_approvals,
};
use aiden_bot_runtime::contracts::bot_session_directory;
use aiden_bot_runtime::error::{BotError, BotResult};
use aiden_shared::tool_approval_scope::{BotApprovalRuleTarget, BotApprovalSiteAction, bot_approval_rule_key};
use tempfile::TempDir;

// ---------------------------------------------------------------------------
// Real in-memory rules store with boundary-level fault injection.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StoreFault {
    None,
    FailBefore,
    FailAfter,
}

struct ControlledRulesStore {
    inner: Arc<MemoryRulesStore>,
    fault: Mutex<StoreFault>,
    before_update: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    after_update: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl ControlledRulesStore {
    fn new(inner: Arc<MemoryRulesStore>) -> Self {
        Self {
            inner,
            fault: Mutex::new(StoreFault::None),
            before_update: Mutex::new(None),
            after_update: Mutex::new(None),
        }
    }

    fn set_fault(&self, fault: StoreFault) {
        *self.fault.lock().unwrap() = fault;
    }

    fn set_before_update(&self, hook: impl FnOnce() + Send + 'static) {
        *self.before_update.lock().unwrap() = Some(Box::new(hook));
    }

    fn set_after_update(&self, hook: impl FnOnce() + Send + 'static) {
        *self.after_update.lock().unwrap() = Some(Box::new(hook));
    }
}

impl RulesStore for ControlledRulesStore {
    fn load(&self) -> Result<ToolApprovalRulesDocument, RulesError> {
        self.inner.load()
    }

    fn update(&self, mutation: RulesMutation<'_>) -> Result<(), RulesError> {
        let fault = *self.fault.lock().unwrap();
        if fault == StoreFault::FailBefore {
            return Err(RulesError::Message("disk unavailable".to_owned()));
        }
        let before = self.before_update.lock().unwrap().take();
        if let Some(hook) = before {
            hook();
        }
        let result = self.inner.update(mutation);
        if result.is_ok() {
            let after = self.after_update.lock().unwrap().take();
            if let Some(hook) = after {
                hook();
            }
            if fault == StoreFault::FailAfter {
                return Err(RulesError::Message("acknowledgement lost".to_owned()));
            }
        }
        result
    }
}

// ---------------------------------------------------------------------------
// Fixture mirroring the TS service fixture.
// ---------------------------------------------------------------------------

struct Shared {
    connection_name: Mutex<String>,
    connection_calls: AtomicUsize,
    connection_fails: AtomicBool,
    folders: Mutex<Vec<BotAllowedEntry>>,
    logs: Mutex<Vec<String>>,
}

struct Fixture {
    _temp: TempDir,
    dir: PathBuf,
    now: Arc<Mutex<i64>>,
    memory_store: Arc<MemoryRulesStore>,
    store: Arc<ControlledRulesStore>,
    rules: Arc<ToolApprovalRuleBook>,
    tallies: BotApprovalTallies,
    approvals: Arc<BotApprovals>,
    service: BotAllowList,
    deps: BotAllowListDeps,
    shared: Arc<Shared>,
    profile_dir: Arc<Mutex<PathBuf>>,
}

fn connection_target(server_id: &str, tool: &str) -> BotApprovalRuleTarget {
    BotApprovalRuleTarget::Connection { server_id: server_id.to_owned(), tool: tool.to_owned() }
}

fn cal() -> BotApprovalRuleTarget {
    connection_target("gcal", "create_event")
}

fn site(host: &str, action: BotApprovalSiteAction) -> BotApprovalRuleTarget {
    BotApprovalRuleTarget::Site { host: host.to_owned(), action }
}

fn context_ok() -> Option<BotApprovalSettlementContext> {
    let validate: AssertCurrent =
        Arc::new(|| -> Pin<Box<dyn Future<Output = BotResult<()>> + Send>> { Box::pin(async { Ok(()) }) });
    Some(BotApprovalSettlementContext { validate_publication: Some(validate) })
}

fn is_format_character(character: char) -> bool {
    let code = character as u32;
    character.is_control()
        || matches!(
            code,
            0x00AD
                | 0x0600..=0x0605
                | 0x061C
                | 0x06DD
                | 0x070F
                | 0x0890..=0x0891
                | 0x08E2
                | 0x180E
                | 0x200B..=0x200F
                | 0x202A..=0x202E
                | 0x2060..=0x2064
                | 0x2066..=0x206F
                | 0xFEFF
                | 0xFFF9..=0xFFFB
                | 0x110BD
                | 0x110CD
                | 0x13430..=0x1343F
                | 0x1BCA0..=0x1BCA3
                | 0x1D173..=0x1D17A
                | 0xE0001
                | 0xE0020..=0xE007F
        )
}

fn assert_safe_display_text(value: &str) {
    assert!(!value.chars().any(is_format_character), "display has control/format characters: {value:?}");
    let lower = value.to_lowercase();
    assert!(
        !lower.contains("http://") && !lower.contains("https://") && !lower.contains("file://"),
        "display still contains a URL: {value:?}"
    );
    assert!(
        value.chars().all(|character| {
            let code = character as u32;
            !(0xD800..=0xDFFF).contains(&code)
        }),
        "display contains a lone surrogate: {value:?}"
    );
}

fn assert_sanitized_display(value: &str) {
    assert!(value.encode_utf16().count() <= 200, "display is not bounded: {value:?}");
    assert_eq!(value, value.trim(), "display is not trimmed: {value:?}");
    assert_safe_display_text(value);
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().to_path_buf();
        let now = Arc::new(Mutex::new(1_793_793_600_000i64));
        let next_id = Arc::new(AtomicU64::new(0));
        let memory_store = Arc::new(MemoryRulesStore::new(empty_tool_approval_rules_document()));
        let store = Arc::new(ControlledRulesStore::new(Arc::clone(&memory_store)));
        let rules_store: Arc<dyn RulesStore> = Arc::clone(&store) as Arc<dyn RulesStore>;
        let rules = Arc::new(ToolApprovalRuleBook::new(
            rules_store,
            Some(Arc::new({
                let now = Arc::clone(&now);
                move || *now.lock().unwrap()
            })),
            Some(Arc::new({
                let next_id = Arc::clone(&next_id);
                move || format!("rule{}", next_id.fetch_add(1, Ordering::SeqCst) + 1)
            })),
            Some(Arc::new(|_| true)),
        ));
        let profile_dir = Arc::new(Mutex::new(dir.clone()));
        let tallies = create_bot_approval_tallies(
            {
                let profile_dir = Arc::clone(&profile_dir);
                move || profile_dir.lock().unwrap().clone()
            },
            Some(Arc::new({
                let now = Arc::clone(&now);
                move || *now.lock().unwrap()
            })),
        );
        let approvals = Arc::new(create_bot_approvals(BotApprovalsOptions::new(|_| Ok(()))));
        let shared = Arc::new(Shared {
            connection_name: Mutex::new("Google Calendar".to_owned()),
            connection_calls: AtomicUsize::new(0),
            connection_fails: AtomicBool::new(false),
            folders: Mutex::new(vec![BotAllowedEntry {
                kind: "folder".to_owned(),
                id: "folder_root_a".to_owned(),
                bot_id: "bot".to_owned(),
                what: "Folder · ~/Taxes".to_owned(),
                created_at: aiden_approvals::js_date::to_iso_string(1_793_793_601_000),
                uses: 0,
                last_used_at: None,
            }]),
            logs: Mutex::new(Vec::new()),
        });
        let folder_state = Arc::clone(&shared);
        let folder_entries: Arc<
            dyn Fn(Option<&str>) -> Pin<Box<dyn Future<Output = BotResult<Vec<BotAllowedEntry>>> + Send>> + Send + Sync,
        > = Arc::new(move |bot_id: Option<&str>| {
            let state = Arc::clone(&folder_state);
            let bot_id = bot_id.map(str::to_owned);
            let future: Pin<Box<dyn Future<Output = BotResult<Vec<BotAllowedEntry>>> + Send>> = Box::pin(async move {
                let rows = state.folders.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                Ok(rows.iter().filter(|row| bot_id.as_deref().is_none_or(|id| row.bot_id == id)).cloned().collect())
            });
            future
        });
        let revoke_state = Arc::clone(&shared);
        let revoke_folder: Arc<
            dyn Fn(String, String) -> Pin<Box<dyn Future<Output = BotResult<bool>> + Send>> + Send + Sync,
        > = Arc::new(move |bot_id: String, source_id: String| {
            let state = Arc::clone(&revoke_state);
            let future: Pin<Box<dyn Future<Output = BotResult<bool>> + Send>> = Box::pin(async move {
                let mut rows = state.folders.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                let before = rows.len();
                let entry_id = format!("folder_{source_id}");
                rows.retain(|row| row.bot_id != bot_id || row.id != entry_id);
                Ok(before != rows.len())
            });
            future
        });
        let bot_name: Arc<
            dyn Fn(&str) -> Pin<Box<dyn Future<Output = BotResult<Option<String>>> + Send>> + Send + Sync,
        > = Arc::new(|_bot_id: &str| {
            let future: Pin<Box<dyn Future<Output = BotResult<Option<String>>> + Send>> =
                Box::pin(async { Ok(Some("Jester".to_owned())) });
            future
        });
        let connection_state = Arc::clone(&shared);
        let connection_name: Arc<
            dyn Fn(&str) -> Pin<Box<dyn Future<Output = BotResult<Option<String>>> + Send>> + Send + Sync,
        > = Arc::new(move |_server_id: &str| {
            let state = Arc::clone(&connection_state);
            let future: Pin<Box<dyn Future<Output = BotResult<Option<String>>> + Send>> = Box::pin(async move {
                state.connection_calls.fetch_add(1, Ordering::SeqCst);
                if state.connection_fails.load(Ordering::SeqCst) {
                    return Err(BotError::new("Replay must not read today's display metadata"));
                }
                Ok(Some(state.connection_name.lock().unwrap().clone()))
            });
            future
        });
        let log_state = Arc::clone(&shared);
        let log: Option<Arc<dyn Fn(&str, String) + Send + Sync>> = Some(Arc::new(move |_message, error| {
            log_state.logs.lock().unwrap().push(error);
        }));
        let deps = BotAllowListDeps {
            rules: Arc::clone(&rules),
            folder_entries,
            revoke_folder,
            tallies: tallies.clone(),
            approvals: Arc::clone(&approvals),
            bot_name,
            connection_name,
            log,
        };
        let service = create_bot_allow_list(deps.clone());
        Self {
            _temp: temp,
            dir,
            now,
            memory_store,
            store,
            rules,
            tallies,
            approvals,
            service,
            deps,
            shared,
            profile_dir,
        }
    }

    fn reopen(&self) -> BotAllowList {
        create_bot_allow_list(self.deps.clone())
    }

    fn advance(&self, ms: i64) {
        *self.now.lock().unwrap() += ms;
    }

    fn rename(&self, value: &str) {
        *self.shared.connection_name.lock().unwrap() = value.to_owned();
    }

    fn fail_connection_name(&self) {
        self.shared.connection_fails.store(true, Ordering::SeqCst);
    }

    fn connection_calls(&self) -> usize {
        self.shared.connection_calls.load(Ordering::SeqCst)
    }

    fn logs_len(&self) -> usize {
        self.shared.logs.lock().unwrap().len()
    }

    fn restore_profile_dir(&self) {
        *self.profile_dir.lock().unwrap() = self.dir.clone();
    }

    fn input(&self, id: &str) -> BotApprovalSettlementInput {
        self.input_with(id, BotApprovalAnswer::Allow, false)
    }

    fn input_with(&self, id: &str, answer: BotApprovalAnswer, offered: bool) -> BotApprovalSettlementInput {
        settlement_input(self, &cal(), "Create event", id, answer, offered, "requirements")
    }

    async fn seed(&self) {
        for index in 0..3 {
            self.advance(1_000);
            self.service
                .settle(self.input_with(&format!("seed-{index}"), BotApprovalAnswer::Allow, false), None)
                .await
                .unwrap();
        }
    }

    fn tally_path(&self, bot_id: &str) -> PathBuf {
        bot_session_directory(&self.dir, bot_id).join(BOT_APPROVAL_TALLIES_FILE)
    }
}

fn settlement_input(
    f: &Fixture,
    target: &BotApprovalRuleTarget,
    title: &str,
    id: &str,
    answer: BotApprovalAnswer,
    offered: bool,
    requirements_fingerprint: &str,
) -> BotApprovalSettlementInput {
    let consent_revision = f.rules.bot_consent_revision("bot", target).unwrap();
    let fingerprint = format!("fp-{id}");
    BotApprovalSettlementInput {
        bot_id: "bot".to_owned(),
        hint_eligible: None,
        remember: BotApprovalRuleRemember {
            target: target.clone(),
            title: title.to_owned(),
            offer: offered.then_some(3),
        },
        requirements: Some(BotApprovalRequirements {
            target: target.clone(),
            requirements_fingerprint: requirements_fingerprint.to_owned(),
            consent_revision,
            authorization_fingerprint: fingerprint.clone(),
            matched_rule_id: None,
        }),
        decision: BotApprovalDecision {
            id: id.to_owned(),
            authorization_fingerprint: fingerprint,
            answer,
            source: BotApprovalSource::Person,
        },
    }
}

fn settlement_for_decision(
    f: &Fixture,
    target: &BotApprovalRuleTarget,
    title: &str,
    decision: BotApprovalDecision,
    offered: bool,
    requirements_fingerprint: &str,
) -> BotApprovalSettlementInput {
    let consent_revision = f.rules.bot_consent_revision("bot", target).unwrap();
    BotApprovalSettlementInput {
        bot_id: "bot".to_owned(),
        hint_eligible: None,
        remember: BotApprovalRuleRemember {
            target: target.clone(),
            title: title.to_owned(),
            offer: offered.then_some(3),
        },
        requirements: Some(BotApprovalRequirements {
            target: target.clone(),
            requirements_fingerprint: requirements_fingerprint.to_owned(),
            consent_revision,
            authorization_fingerprint: decision.authorization_fingerprint.clone(),
            matched_rule_id: None,
        }),
        decision,
    }
}

fn card_request(
    wait_id: &str,
    target: &BotApprovalRuleTarget,
    offered: Option<u32>,
    consent_revision: &str,
    prepare: Option<PrepareAllowListRelease>,
) -> BotApprovalRequest {
    let mut request = BotApprovalRequest::new(
        "bot",
        wait_id,
        &format!("provider-{wait_id}"),
        "browser_click",
        "Save",
        &format!("fp-{wait_id}"),
    );
    if let Some(count) = offered {
        request.always = Some(BotApprovalOffer { key: bot_approval_rule_key(target), count });
    }
    request.allow_list = Some(BotApprovalAllowList {
        target: target.clone(),
        requirements_fingerprint: "requirements".to_owned(),
        consent_revision: consent_revision.to_owned(),
    });
    request.prepare_allow_list_release = prepare;
    request
}

async fn seed_site_tallies(f: &Fixture, target: &BotApprovalRuleTarget) {
    for index in 0..3 {
        let decision = BotApprovalDecision {
            id: format!("site-seed-{index}"),
            authorization_fingerprint: format!("site-fp-{index}"),
            answer: BotApprovalAnswer::Allow,
            source: BotApprovalSource::Person,
        };
        f.tallies
            .record(
                "bot",
                BotApprovalTallyKey::Target(target.clone()),
                BotApprovalDecisionEntry { decision, offered: false, decided_at: None, publication_context: None },
                None,
            )
            .await
            .unwrap();
    }
}

fn replacement_prepare(
    f: &Fixture,
    target: &BotApprovalRuleTarget,
    replacement_id: &str,
    authorization_fingerprint: &str,
) -> (PrepareAllowListRelease, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_for_prepare = Arc::clone(&calls);
    let rules = Arc::clone(&f.rules);
    let target_for_prepare = target.clone();
    let replacement_id = replacement_id.to_owned();
    let authorization_fingerprint = authorization_fingerprint.to_owned();
    let prepare: PrepareAllowListRelease = Arc::new(move |release: BotAllowListRelease| {
        let rules = Arc::clone(&rules);
        let calls = Arc::clone(&calls_for_prepare);
        let target = target_for_prepare.clone();
        let replacement_id = replacement_id.clone();
        let authorization_fingerprint = authorization_fingerprint.clone();
        let future: Pin<Box<dyn Future<Output = BotResult<Option<BotApprovalDecision>>> + Send>> =
            Box::pin(async move {
                assert_eq!(release.target, target);
                let matched = rules.match_bot("bot", &target).unwrap().expect("published rule");
                assert_eq!(matched.id, release.rule_id);
                calls.fetch_add(1, Ordering::SeqCst);
                Ok(Some(BotApprovalDecision {
                    id: replacement_id,
                    authorization_fingerprint,
                    answer: BotApprovalAnswer::Allow,
                    source: BotApprovalSource::AllowList,
                }))
            });
        future
    });
    (prepare, calls)
}

// ---------------------------------------------------------------------------
// Service cases.
// ---------------------------------------------------------------------------

/// ts: service: Always allow on the very first card saves the rule and stops the next card
#[tokio::test]
async fn service_always_allow_on_the_very_first_card_saves_the_rule_and_stops_the_next_card() {
    let f = Fixture::new();
    let target = cal();
    let offer = f.service.offer("bot", &target).await;
    assert_eq!(offer, Some(BotAllowOffer { count: 0 }));
    let mut first = f.input_with("first", BotApprovalAnswer::AllowAlways, false);
    first.remember.offer = offer.map(|offer| offer.count);
    assert_eq!(first.remember.offer, Some(0));
    let saved = f.service.settle(first, context_ok()).await.unwrap();
    assert!(saved.publication.is_some());
    assert_eq!(f.rules.list_bot(Some("bot")).unwrap()[0].label, "Google Calendar · Create event");
    assert!(f.service.match_rule("bot", &target).await.unwrap().is_some(), "the next call runs without a card");
    assert_eq!(f.service.offer("bot", &target).await, None);
}

/// ts: service: three approvals offer Always, once assigns one durable weekly hint, and publication resets only its history
#[tokio::test]
async fn service_three_approvals_offer_always_once_assigns_one_durable_weekly_hint_and_publication_resets_only_its_history()
 {
    let f = Fixture::new();
    let target = cal();
    assert_eq!(f.service.offer("bot", &target).await, Some(BotAllowOffer { count: 0 }));
    f.seed().await;
    assert_eq!(f.service.offer("bot", &target).await, Some(BotAllowOffer { count: 3 }));
    let once = f.input_with("fourth", BotApprovalAnswer::Allow, true);
    let result = f.service.settle(once.clone(), None).await.unwrap();
    let expected = bot_approval_nudge_hint(
        &BotApprovalHintContext {
            label: "Google Calendar · Create event".to_owned(),
            choice: "Always allow for Jester".to_owned(),
            place: Some("add a rule in Settings → Approvals & Automation → Approvals".to_owned()),
        },
        4,
    );
    assert_eq!(result.hint, Some(expected));
    assert_eq!(f.reopen().settle(once, None).await.unwrap(), result);
    f.advance(86_400_000);
    assert_eq!(
        f.service.settle(f.input_with("next-day", BotApprovalAnswer::Allow, true), None).await.unwrap(),
        BotApprovalSettlement::default()
    );
    let always = f.input_with("always", BotApprovalAnswer::AllowAlways, true);
    let guarded = Arc::new(AtomicUsize::new(0));
    let guarded_for_validate = Arc::clone(&guarded);
    let validate: AssertCurrent = Arc::new(move || {
        guarded_for_validate.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(()) })
    });
    let saved = f
        .service
        .settle(always, Some(BotApprovalSettlementContext { validate_publication: Some(validate) }))
        .await
        .unwrap();
    assert_eq!(guarded.load(Ordering::SeqCst), 1);
    let publication = saved.publication.expect("publication");
    assert_eq!(f.rules.list_bot(Some("bot")).unwrap()[0].label, "Google Calendar · Create event");
    assert_eq!(f.service.offer("bot", &target).await, None);
    f.service.used("bot", &publication.rule_id).await.unwrap();
    assert_eq!(f.rules.list_bot(Some("bot")).unwrap()[0].uses, 1);
}

/// ts: service: Once and Deny replay use the original offer while keeping exact decision identity
#[tokio::test]
async fn service_once_and_deny_replay_use_the_original_offer_while_keeping_exact_decision_identity() {
    let f = Fixture::new();
    let target = cal();
    for id in ["first", "second"] {
        f.service.settle(f.input(id), None).await.unwrap();
    }
    let third = f.input("third");
    assert_eq!(f.service.settle(third.clone(), None).await.unwrap(), BotApprovalSettlement::default());
    let mut third = third;
    third.remember.offer = f.service.offer("bot", &target).await.map(|offer| offer.count);
    assert_eq!(third.remember.offer, Some(3));
    assert_eq!(f.reopen().settle(third, None).await.unwrap(), BotApprovalSettlement::default());
    assert_eq!(f.tallies.nudge("bot", BotApprovalTallyKey::Target(target.clone())).await.unwrap(), Some(3));
    let mut deny = f.input_with("denied", BotApprovalAnswer::Deny, true);
    assert_eq!(f.service.settle(deny.clone(), None).await.unwrap(), BotApprovalSettlement::default());
    deny.remember.offer = None;
    assert_eq!(f.service.offer("bot", &target).await, Some(BotAllowOffer { count: 0 }));
    let ledger_path = f.tally_path("bot");
    let before_replay = std::fs::read_to_string(&ledger_path).unwrap();
    assert_eq!(f.reopen().settle(deny.clone(), None).await.unwrap(), BotApprovalSettlement::default());
    assert_eq!(
        std::fs::read_to_string(&ledger_path).unwrap(),
        before_replay,
        "a recomputed no-offer denial replay does not recount or rewrite its receipt"
    );
    let mut changed_answer = deny.clone();
    changed_answer.decision.answer = BotApprovalAnswer::Allow;
    let mut changed_source = deny.clone();
    changed_source.decision.source = BotApprovalSource::Expiry;
    let mut changed_fingerprint = deny.clone();
    changed_fingerprint.decision.authorization_fingerprint = "other".to_owned();
    let mut changed_target = deny.clone();
    changed_target.remember.target = connection_target("gcal", "delete_event");
    for changed in [changed_answer, changed_source, changed_fingerprint, changed_target] {
        let error = f.service.settle(changed, None).await.unwrap_err();
        assert!(error.message().contains("immutable identity"), "{}", error.message());
    }
}

/// ts: service: a replay returns the original hint after app and title changes
#[tokio::test]
async fn service_a_replay_returns_the_original_hint_after_app_and_title_changes() {
    let f = Fixture::new();
    f.seed().await;
    let input = f.input_with("hint-replay", BotApprovalAnswer::Allow, true);
    let first = f.service.settle(input.clone(), None).await.unwrap();
    assert!(first.hint.as_deref().unwrap().contains("Google Calendar · Create event"));
    f.rename("Changed app");
    let mut changed = input;
    changed.remember.title = "Changed title".to_owned();
    changed.remember.offer = None;
    f.fail_connection_name();
    f.advance(8 * 86_400_000);
    let calls_before = f.connection_calls();
    let replay = f.reopen().settle(changed, None).await.unwrap();
    assert_eq!(replay, first);
    assert_eq!(f.connection_calls(), calls_before, "Replay must not read today's display metadata");
}

/// ts: service: Always publishes a canonical sanitized title ${JSON.stringify(title.slice(-24))}
#[tokio::test]
async fn service_always_publishes_a_canonical_sanitized_title_json_stringify_title_slice_24() {
    let titles = [
        format!("{} remainder", "x".repeat(199)),
        "https:// foo".to_owned(),
        "file:// /secret".to_owned(),
        format!("{}😀 tail", "x".repeat(199)),
        // Rust strings cannot carry a lone UTF-16 surrogate; cover the representable
        // controls and bidi override from the TS input.
        "bad title\u{202e}\0".to_owned(),
    ];
    for title in titles {
        let f = Fixture::new();
        let mut input = f.input_with("display", BotApprovalAnswer::AllowAlways, true);
        input.remember.title = title;
        let result = f.service.settle(input, context_ok()).await.unwrap();
        assert!(result.publication.is_some());
        let saved = f.tallies.publication("bot", "display", "fp-display").await.unwrap().expect("saved");
        for value in [&saved.context.title, &saved.context.label] {
            assert_sanitized_display(value);
        }
        assert_eq!(f.rules.list_bot(Some("bot")).unwrap()[0].label, saved.context.label);
    }
}

/// ts: service: a failed publication keeps its immutable original context across rename and live retry
#[tokio::test]
async fn service_a_failed_publication_keeps_its_immutable_original_context_across_rename_and_live_retry() {
    let f = Fixture::new();
    f.seed().await;
    let mut input = f.input_with("save", BotApprovalAnswer::AllowAlways, true);
    f.store.set_fault(StoreFault::FailBefore);
    assert_eq!(f.service.settle(input.clone(), context_ok()).await.unwrap(), BotApprovalSettlement::default());
    assert_eq!(f.logs_len(), 1);
    assert_eq!(f.rules.list_bot(Some("bot")).unwrap().len(), 0);
    f.rename("Renamed Calendar");
    input.remember.title = "Changed title".to_owned();
    f.store.set_fault(StoreFault::None);
    let result = f.reopen().settle(input, context_ok()).await.unwrap();
    assert!(result.publication.is_some());
    assert_eq!(f.rules.list_bot(Some("bot")).unwrap()[0].label, "Google Calendar · Create event");
    let saved = f.tallies.publication("bot", "save", "fp-save").await.unwrap().expect("publication");
    assert_eq!(saved.context.title, "Create event");
}

/// ts: service: publication guard refusal propagates and never writes consent
#[tokio::test]
async fn service_publication_guard_refusal_propagates_and_never_writes_consent() {
    let f = Fixture::new();
    let validate: AssertCurrent = Arc::new(|| -> Pin<Box<dyn Future<Output = BotResult<()>> + Send>> {
        Box::pin(async { Err(BotError::new("page changed")) })
    });
    let error = f
        .service
        .settle(
            f.input_with("stale", BotApprovalAnswer::AllowAlways, true),
            Some(BotApprovalSettlementContext { validate_publication: Some(validate) }),
        )
        .await
        .unwrap_err();
    assert!(error.message().contains("page changed"), "{}", error.message());
    assert_eq!(f.rules.list_bot(Some("bot")).unwrap().len(), 0);
    assert_eq!(f.logs_len(), 0);
}

/// ts: service: no fresh grant without a live guard; startup acknowledges only known receipts and never regrants after Remove
#[tokio::test]
async fn service_no_fresh_grant_without_a_live_guard_startup_acknowledges_only_known_receipts_and_never_regrants_after_remove()
 {
    let f = Fixture::new();
    let input = f.input_with("pending", BotApprovalAnswer::AllowAlways, true);
    assert_eq!(f.service.settle(input.clone(), None).await.unwrap(), BotApprovalSettlement::default());
    assert_eq!(f.rules.list_bot(Some("bot")).unwrap().len(), 0);
    f.reopen().reconcile("bot", Vec::new()).await.unwrap();
    assert_eq!(f.rules.list_bot(Some("bot")).unwrap().len(), 0);
    f.rules.grant_bot("bot", &cal(), "Google Calendar · Create event", &input.decision.id, None).unwrap();
    let entry = f.rules.list_bot(Some("bot")).unwrap()[0].clone();
    assert!(f.rules.revoke_bot("bot", &entry.id).unwrap());
    f.rename("Renamed");
    f.reopen().reconcile("bot", Vec::new()).await.unwrap();
    assert_eq!(
        f.tallies.publication("bot", "pending", "fp-pending").await.unwrap().unwrap().status,
        BotApprovalPublicationStatus::Revoked
    );
    assert_eq!(f.service.settle(input, None).await.unwrap(), BotApprovalSettlement::default());
    assert_eq!(f.rules.list_bot(Some("bot")).unwrap().len(), 0);
}

/// ts: service: list/remove joins owned folders and rules newest first; folder rows do not become rule uses
#[tokio::test]
async fn service_list_remove_joins_owned_folders_and_rules_newest_first_folder_rows_do_not_become_rule_uses() {
    let f = Fixture::new();
    f.service.settle(f.input_with("save", BotApprovalAnswer::AllowAlways, true), context_ok()).await.unwrap();
    let rows = f.service.list(Some("bot")).await.unwrap();
    assert_eq!(rows.iter().map(|row| row.kind.as_str()).collect::<Vec<_>>(), vec!["folder", "rule"]);
    f.advance(2_000);
    let newer = f
        .rules
        .grant_bot("bot", &connection_target("gcal", "update_event"), "Update event", "newer-rule", None)
        .unwrap();
    assert_eq!(newer.status(), "published");
    let newer_rule_id = match newer {
        BotGrantResult::Published(rule) => rule.id,
        BotGrantResult::Revoked => panic!("Newer rule did not publish"),
    };
    assert_eq!(
        f.service.list(Some("bot")).await.unwrap().into_iter().map(|row| row.id).collect::<Vec<_>>(),
        vec![newer_rule_id.clone(), "folder_root_a".to_owned(), rows[1].id.clone()],
        "the combined list interleaves newer rules, folders and older rules"
    );
    assert_eq!(f.service.remove("bot", &newer_rule_id).await.unwrap(), true);
    assert_eq!(f.service.remove("other", "folder_root_a").await.unwrap(), false);
    assert_eq!(f.service.remove("bot", "folder_root_a").await.unwrap(), true);
    assert_eq!(
        f.service.list(Some("bot")).await.unwrap().into_iter().map(|row| row.kind).collect::<Vec<_>>(),
        vec!["rule"]
    );
    assert_eq!(f.service.remove("bot", &rows[1].id).await.unwrap(), true);
}

/// ts: service: folder Once/Not now history, hint and committed Always recovery retain exact decisions
#[tokio::test]
async fn service_folder_once_not_now_history_hint_and_committed_always_recovery_retain_exact_decisions() {
    let f = Fixture::new();
    let path = "/Users/p/Taxes";
    let folder_input =
        |decision_id: &str, fingerprint: &str, answer: FolderAnswer, offered: bool| BotFolderApprovalInput {
            bot_id: "bot".to_owned(),
            path: path.to_owned(),
            decision_id: decision_id.to_owned(),
            authorization_fingerprint: fingerprint.to_owned(),
            source: BotApprovalSource::Person,
            answer,
            offered,
            decided_at: None,
            label: None,
            origin: None,
        };
    for index in 0..3 {
        f.service
            .settle_folder(folder_input(
                &format!("folder-{index}"),
                &format!("folder-fp-{index}"),
                FolderAnswer::Once,
                false,
            ))
            .await
            .unwrap();
    }
    assert_eq!(f.service.folder_offer("bot", path).await, Some(BotAllowOffer { count: 3 }));
    let fourth = folder_input("folder-4", "folder-fp-4", FolderAnswer::Once, true);
    let result = f.service.settle_folder(fourth.clone()).await.unwrap();
    let hint = result.hint.as_deref().unwrap();
    assert!(hint.contains("“Always for this folder”"), "{hint}");
    assert!(!hint.contains("Allowed without asking"), "{hint}");
    assert_eq!(f.service.settle_folder(fourth).await.unwrap(), result);
    f.service.settle_folder(folder_input("folder-deny", "folder-fp-deny", FolderAnswer::NotNow, false)).await.unwrap();
    assert_eq!(f.service.folder_offer("bot", path).await, None);
    f.service.settle_folder(folder_input("folder-save", "folder-fp-save", FolderAnswer::Always, false)).await.unwrap();
    assert_eq!(f.service.folder_offer("bot", path).await, None);
    f.service.forget_bot("bot").await.unwrap();
    match f.service.decision("bot", "folder-4", "folder-fp-4").await {
        Ok(value) => assert!(value.is_none()),
        Err(error) => assert!(error.message().contains("no longer exists"), "{}", error.message()),
    }
}

/// ts: service: committed publication with lost acknowledgement reconciles history, preserves later denial and never releases on replay
#[tokio::test]
async fn service_committed_publication_with_lost_acknowledgement_reconciles_history_preserves_later_denial_and_never_releases_on_replay()
 {
    let f = Fixture::new();
    f.seed().await;
    let input = f.input_with("ambiguous", BotApprovalAnswer::AllowAlways, true);
    f.store.set_fault(StoreFault::FailAfter);
    assert_eq!(f.service.settle(input.clone(), context_ok()).await.unwrap(), BotApprovalSettlement::default());
    f.store.set_fault(StoreFault::None);
    assert_eq!(f.rules.list_bot(Some("bot")).unwrap().len(), 1);
    assert_eq!(f.tallies.pending_publications("bot").await.unwrap().len(), 1);
    f.advance(1_000);
    f.service.settle(f.input_with("later-denial", BotApprovalAnswer::Deny, false), None).await.unwrap();
    f.reopen().reconcile("bot", Vec::new()).await.unwrap();
    assert_eq!(f.tallies.pending_publications("bot").await.unwrap().len(), 0);
    assert_eq!(
        f.tallies.publication("bot", "ambiguous", "fp-ambiguous").await.unwrap().unwrap().status,
        BotApprovalPublicationStatus::Published
    );
    let rule_id = f.rules.list_bot(Some("bot")).unwrap()[0].id.clone();
    assert!(f.rules.revoke_bot("bot", &rule_id).unwrap());
    assert_eq!(f.service.settle(input, None).await.unwrap(), BotApprovalSettlement::default());
    assert_eq!(f.service.offer("bot", &cal()).await, Some(BotAllowOffer { count: 0 }));
    assert_eq!(f.rules.list_bot(Some("bot")).unwrap().len(), 0);
}

/// ts: service: tally completion failure after publication preserves the human fallback and startup repair
#[tokio::test]
async fn service_tally_completion_failure_after_publication_preserves_the_human_fallback_and_startup_repair() {
    let f = Fixture::new();
    let input = f.input_with("completion-failed", BotApprovalAnswer::AllowAlways, true);
    let wrong = tempfile::tempdir().unwrap();
    let wrong_path = wrong.path().to_path_buf();
    let profile_dir = Arc::clone(&f.profile_dir);
    f.store.set_after_update(move || {
        *profile_dir.lock().unwrap() = wrong_path.clone();
    });
    assert_eq!(f.service.settle(input, context_ok()).await.unwrap(), BotApprovalSettlement::default());
    assert_eq!(f.logs_len(), 1);
    assert_eq!(f.rules.list_bot(Some("bot")).unwrap().len(), 1);
    f.restore_profile_dir();
    f.reopen().reconcile("bot", Vec::new()).await.unwrap();
    assert_eq!(f.tallies.pending_publications("bot").await.unwrap().len(), 0);
}

/// ts: service: startup isolates a corrupt Bot and completes other Bots' known history without publication
#[tokio::test]
async fn service_startup_isolates_a_corrupt_bot_and_completes_other_bots_known_history_without_publication() {
    let f = Fixture::new();
    let input = f.input_with("startup", BotApprovalAnswer::AllowAlways, true);
    // Pending consent has no live guard and grants nothing.
    f.service.settle(input.clone(), None).await.unwrap();
    f.rules.grant_bot("bot", &cal(), "Original action", &input.decision.id, None).unwrap();
    let corrupt = bot_session_directory(&f.dir, "corrupt");
    std::fs::create_dir_all(&corrupt).unwrap();
    std::fs::write(corrupt.join(BOT_APPROVAL_TALLIES_FILE), "not json").unwrap();
    let failures = Arc::new(Mutex::new(Vec::<String>::new()));
    let failures_for_callback = Arc::clone(&failures);
    // Startup must not grant access.
    f.store.set_fault(StoreFault::FailBefore);
    let receipt = BotFolderApprovalReceipt {
        bot_id: "folder-bot".to_owned(),
        decision_id: "original-folder".to_owned(),
        path: "/Taxes".to_owned(),
        authorization_fingerprint: "folder-proof".to_owned(),
        offered: false,
        decided_at: 1_000,
        answer: "always".to_owned(),
        source: BotApprovalSource::Person,
    };
    reconcile_bot_allow_list_history(
        &f.service,
        &["corrupt".to_owned(), "bot".to_owned(), "folder-bot".to_owned()],
        &[receipt],
        |bot_id, _| failures_for_callback.lock().unwrap().push(bot_id.to_owned()),
    )
    .await;
    assert_eq!(*failures.lock().unwrap(), vec!["corrupt"]);
    assert_eq!(
        f.tallies.publication("bot", "startup", "fp-startup").await.unwrap().unwrap().status,
        BotApprovalPublicationStatus::Published
    );
    assert_eq!(
        f.tallies.decision("folder-bot", "original-folder", "folder-proof").await.unwrap().unwrap().answer,
        BotApprovalAnswer::AllowAlways
    );
    assert_eq!(f.rules.list_bot(None).unwrap().len(), 1);
}

/// ts: service: a legacy Always decision without its original publication context cannot create consent
#[tokio::test]
async fn service_a_legacy_always_decision_without_its_original_publication_context_cannot_create_consent() {
    let f = Fixture::new();
    let input = f.input_with("legacy", BotApprovalAnswer::AllowAlways, true);
    f.tallies
        .record(
            "bot",
            BotApprovalTallyKey::Target(cal()),
            BotApprovalDecisionEntry {
                decision: input.decision.clone(),
                offered: true,
                decided_at: None,
                publication_context: None,
            },
            None,
        )
        .await
        .unwrap();
    let guards = Arc::new(AtomicUsize::new(0));
    let guards_for_validate = Arc::clone(&guards);
    let validate: AssertCurrent = Arc::new(move || {
        guards_for_validate.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(()) })
    });
    let result = f
        .service
        .settle(input, Some(BotApprovalSettlementContext { validate_publication: Some(validate) }))
        .await
        .unwrap();
    assert_eq!(result, BotApprovalSettlement::default());
    assert_eq!(guards.load(Ordering::SeqCst), 0);
    assert_eq!(f.rules.list_bot(None).unwrap().len(), 0);
    assert_eq!(f.logs_len(), 1);
}

/// ts: service: every eligible older sibling carries its target without an offer; unrelated and rejected probes stay waiting
#[tokio::test]
async fn service_every_eligible_older_sibling_carries_its_target_without_an_offer_unrelated_and_rejected_probes_stay_waiting()
 {
    let f = Fixture::new();
    let automatic = Arc::new(Mutex::new(Vec::<String>::new()));
    let mut waiting = Vec::new();
    for id in ["older", "stale", "unrelated", "rule-ask"] {
        let target = if id == "unrelated" { connection_target("gcal", "delete_event") } else { cal() };
        let mut request = BotApprovalRequest::new("bot", id, "provider-shared", "calendar", id, &format!("old-{id}"));
        if id != "rule-ask" {
            request.allow_list = Some(BotApprovalAllowList {
                target: target.clone(),
                requirements_fingerprint: format!("requirements-{id}"),
                consent_revision: "old".to_owned(),
            });
            let rules = Arc::clone(&f.rules);
            let automatic_for_prepare = Arc::clone(&automatic);
            let id = id.to_owned();
            let prepare: PrepareAllowListRelease = Arc::new(move |release: BotAllowListRelease| {
                let rules = Arc::clone(&rules);
                let automatic = Arc::clone(&automatic_for_prepare);
                let id = id.clone();
                let future: Pin<Box<dyn Future<Output = BotResult<Option<BotApprovalDecision>>> + Send>> =
                    Box::pin(async move {
                        if id == "stale" {
                            return Ok(None);
                        }
                        let matched = rules.match_bot("bot", &cal()).unwrap().expect("rule");
                        assert_eq!(matched.id, release.rule_id);
                        automatic.lock().unwrap().push(id.clone());
                        Ok(Some(BotApprovalDecision {
                            id: format!("new-{id}"),
                            authorization_fingerprint: format!("new-fp-{id}"),
                            answer: BotApprovalAnswer::Allow,
                            source: BotApprovalSource::AllowList,
                        }))
                    });
                future
            });
            request.prepare_allow_list_release = Some(prepare);
        }
        waiting.push(f.approvals.request(request));
    }
    let result =
        f.service.settle(f.input_with("owner", BotApprovalAnswer::AllowAlways, true), context_ok()).await.unwrap();
    assert!(result.publication.is_some());
    assert_eq!(*automatic.lock().unwrap(), vec!["older"]);
    let older = waiting.remove(0).await.unwrap();
    assert_eq!(
        older,
        BotApprovalDecision {
            id: "new-older".to_owned(),
            authorization_fingerprint: "new-fp-older".to_owned(),
            answer: BotApprovalAnswer::Allow,
            source: BotApprovalSource::AllowList,
        }
    );
    let mut pending_ids: Vec<String> =
        f.approvals.pending(Some("bot")).into_iter().map(|prompt| prompt.wait_id).collect();
    pending_ids.sort();
    assert_eq!(pending_ids, vec!["rule-ask".to_owned(), "stale".to_owned(), "unrelated".to_owned()]);
    for prompt in f.approvals.pending(Some("bot")) {
        assert!(f.approvals.decide(&prompt.wait_id, "deny", None, None));
    }
    for future in waiting {
        assert_eq!(future.await.unwrap().answer, BotApprovalAnswer::Deny);
    }
}

/// ts: service: names and original titles are canonical bounded receipt text
#[tokio::test]
async fn service_names_and_original_titles_are_canonical_bounded_receipt_text() {
    let f = Fixture::new();
    f.rename(&format!("Calendar\u{202e} https://private.example/token {}", "n".repeat(250)));
    let mut input = f.input_with("sanitized", BotApprovalAnswer::AllowAlways, true);
    input.remember.title = format!("Create\u{0000} event file:///private/path {}", "x".repeat(250));
    let result = f.service.settle(input, context_ok()).await.unwrap();
    assert!(result.publication.is_some());
    let saved = f.tallies.publication("bot", "sanitized", "fp-sanitized").await.unwrap().expect("saved");
    assert!(saved.context.label.encode_utf16().count() <= 200);
    assert!(saved.context.title.encode_utf16().count() <= 200);
    assert_sanitized_display(&saved.context.label);
    assert_sanitized_display(&saved.context.title);
    assert_safe_display_text(&format!("{}{}", saved.context.label, saved.context.title));
}

/// ts: service: rule limits suppress offers and concurrent final-slot publications admit just one
#[tokio::test]
async fn service_rule_limits_suppress_offers_and_concurrent_final_slot_publications_admit_just_one() {
    let f = Fixture::new();
    for index in 0..49 {
        let target = connection_target("gcal", &format!("old_{index}"));
        let published =
            f.rules.grant_bot("bot", &target, "Old action", &format!("old-operation-{index}"), None).unwrap();
        assert_eq!(published.status(), "published");
    }
    let make_input = |id: &str| {
        let target = connection_target("gcal", &format!("last_{id}"));
        let mut input =
            settlement_input(&f, &target, "Create event", id, BotApprovalAnswer::AllowAlways, true, "requirements");
        let consent_revision = f.rules.bot_consent_revision("bot", &target).unwrap();
        input.requirements.as_mut().unwrap().consent_revision = consent_revision;
        input
    };
    let input_a = make_input("a");
    let input_b = make_input("b");
    let (result_a, result_b) =
        tokio::join!(f.service.settle(input_a, context_ok()), f.service.settle(input_b, context_ok()));
    let results = [result_a.unwrap(), result_b.unwrap()];
    assert_eq!(results.iter().filter(|result| result.publication.is_some()).count(), 1);
    assert_eq!(f.rules.list_bot(Some("bot")).unwrap().len(), 50);
    f.seed().await;
    assert_eq!(f.service.offer("bot", &cal()).await, None);
    assert_eq!(f.logs_len(), 1);
    assert_eq!(f.service.list(Some("bot")).await.unwrap().into_iter().filter(|row| row.kind == "folder").count(), 1);
}

/// ts: service: expiry and automatic approvals never count as person consent or hint
#[tokio::test]
async fn service_expiry_and_automatic_approvals_never_count_as_person_consent_or_hint() {
    let f = Fixture::new();
    let target = cal();
    for source in [BotApprovalSource::Expiry, BotApprovalSource::AllowList] {
        for index in 0..4 {
            let answer =
                if source == BotApprovalSource::Expiry { BotApprovalAnswer::Deny } else { BotApprovalAnswer::Allow };
            let mut input = f.input_with(&format!("{}-{index}", source.as_str()), answer, true);
            input.decision.source = source;
            assert_eq!(f.service.settle(input, None).await.unwrap(), BotApprovalSettlement::default());
        }
    }
    assert_eq!(f.service.offer("bot", &target).await, Some(BotAllowOffer { count: 0 }));
    assert_eq!(f.rules.list_bot(Some("bot")).unwrap().len(), 0);
}

/// ts: service: the profile rule cap suppresses offers while folder rows stay visible
#[tokio::test]
async fn service_the_profile_rule_cap_suppresses_offers_while_folder_rows_stay_visible() {
    let f = Fixture::new();
    f.seed().await;
    let target = cal();
    let rules: Vec<BotApprovalRule> = (0..1_000)
        .map(|index| BotApprovalRule {
            id: format!("r_{index}"),
            bot_id: format!("other_{index}"),
            target: target.clone(),
            label: "Action".to_owned(),
            created_at: "2026-11-04T12:00:00.000Z".to_owned(),
            uses: 0,
            last_used_at: None,
        })
        .collect();
    f.memory_store
        .update(&mut |draft| {
            draft.set_bot_rules(rules.clone());
            Ok(())
        })
        .unwrap();
    assert_eq!(f.service.offer("bot", &target).await, None);
    assert_eq!(f.service.list(None).await.unwrap().len(), 1_001);
}

/// ts: service: an invalid recovery receipt does not prevent a later valid receipt from settling
#[tokio::test]
async fn service_an_invalid_recovery_receipt_does_not_prevent_a_later_valid_receipt_from_settling() {
    let f = Fixture::new();
    let base = BotFolderApprovalReceipt {
        bot_id: "bot".to_owned(),
        decision_id: String::new(),
        path: String::new(),
        authorization_fingerprint: String::new(),
        offered: false,
        decided_at: 1_793_793_600_000,
        answer: "always".to_owned(),
        source: BotApprovalSource::Person,
    };
    let invalid = BotFolderApprovalReceipt {
        decision_id: "invalid-path".to_owned(),
        authorization_fingerprint: "invalid-fp".to_owned(),
        path: "/bad\0folder".to_owned(),
        ..base.clone()
    };
    let valid = BotFolderApprovalReceipt {
        decision_id: "valid-path".to_owned(),
        authorization_fingerprint: "valid-fp".to_owned(),
        path: "/valid/folder".to_owned(),
        ..base
    };
    let error = f.service.reconcile("bot", vec![invalid, valid]).await.unwrap_err();
    assert!(error.message().contains("tally class"), "{}", error.message());
    assert_eq!(
        f.tallies.decision("bot", "valid-path", "valid-fp").await.unwrap().unwrap().answer,
        BotApprovalAnswer::AllowAlways
    );
    assert!(f.rules.list_bot(Some("bot")).unwrap().is_empty(), "historical recovery never creates authority");
}

/// ts: service: a long valid site ${action} settles offered Once and Always
#[tokio::test]
async fn service_a_long_valid_site_action_settles_offered_once_and_always() {
    let host = format!("{}.{}.{}.{}", "a".repeat(60), "b".repeat(60), "c".repeat(60), "d".repeat(20));
    for action in [BotApprovalSiteAction::Click, BotApprovalSiteAction::Type, BotApprovalSiteAction::Press] {
        let f = Fixture::new();
        let target = site(&host, action);
        for index in 0..3 {
            f.service
                .settle(
                    settlement_input(
                        &f,
                        &target,
                        &host,
                        &format!("seed-{index}"),
                        BotApprovalAnswer::Allow,
                        false,
                        "site-req",
                    ),
                    None,
                )
                .await
                .unwrap();
        }
        assert_eq!(f.service.offer("bot", &target).await, Some(BotAllowOffer { count: 3 }));
        let once = settlement_input(&f, &target, &host, "offered-once", BotApprovalAnswer::Allow, true, "site-req");
        let hint = f.service.settle(once, None).await.unwrap().hint.expect("hint");
        assert!(hint.contains("4 times"), "{hint}");
        let always = settlement_input(&f, &target, &host, "always", BotApprovalAnswer::AllowAlways, true, "site-req");
        let result = f.service.settle(always, context_ok()).await.unwrap();
        assert!(result.publication.is_some());
        let rules = f.rules.list_bot(Some("bot")).unwrap();
        let rule = &rules[0];
        assert_eq!(rule.target, target, "display bounding never changes the enforced host or action");
        assert!(rule.label.encode_utf16().count() <= 200);
    }
}

/// ts: service: a Bot-message decision counts but leaves the weekly person hint available
#[tokio::test]
async fn service_a_bot_message_decision_counts_but_leaves_the_weekly_person_hint_available() {
    let f = Fixture::new();
    f.seed().await;
    let mut bot_turn = f.input_with("bot-turn-fourth", BotApprovalAnswer::Allow, true);
    bot_turn.hint_eligible = Some(false);
    assert_eq!(f.service.settle(bot_turn.clone(), None).await.unwrap(), BotApprovalSettlement::default());
    assert_eq!(f.service.offer("bot", &cal()).await, Some(BotAllowOffer { count: 4 }));
    assert_eq!(f.reopen().settle(bot_turn, None).await.unwrap(), BotApprovalSettlement::default());
    let mut person_fifth = f.input_with("person-fifth", BotApprovalAnswer::Allow, true);
    person_fifth.hint_eligible = Some(true);
    let result = f.service.settle(person_fifth.clone(), None).await.unwrap();
    assert!(result.hint.as_deref().unwrap().contains("5 times in the last 14 days"), "{:?}", result.hint);
    assert_eq!(f.reopen().settle(person_fifth, None).await.unwrap(), result);
}

// ---------------------------------------------------------------------------
// Service integration cases at the real approvals + allow-list boundary.
// ---------------------------------------------------------------------------

/// ts: service integration: own Always and an older no-offer sibling execute through real policy with one human publication
#[tokio::test]
async fn service_integration_own_always_and_an_older_no_offer_sibling_execute_through_real_policy_with_one_human_publication()
 {
    let f = Fixture::new();
    let target = site("docs.example", BotApprovalSiteAction::Click);
    seed_site_tallies(&f, &target).await;
    assert_eq!(f.service.offer("bot", &target).await, Some(BotAllowOffer { count: 3 }));
    let consent_revision = f.rules.bot_consent_revision("bot", &target).unwrap();
    let prepare_owner: PrepareAllowListRelease = Arc::new(|_| {
        let future: Pin<Box<dyn Future<Output = BotResult<Option<BotApprovalDecision>>> + Send>> =
            Box::pin(async { panic!("owner allow-list release must not run") });
        future
    });
    let (prepare_older, older_prepared) = replacement_prepare(&f, &target, "new-older", "new-fp-older");
    let owner_request = card_request("owner", &target, Some(3), &consent_revision, Some(prepare_owner));
    let older_request = card_request("older", &target, None, &consent_revision, Some(prepare_older));
    let owner_wait = f.approvals.request(owner_request);
    let older_wait = f.approvals.request(older_request);
    let pending = f.approvals.pending(Some("bot"));
    assert_eq!(pending.len(), 2);
    let owner_prompt = pending.iter().find(|prompt| prompt.wait_id == "owner").unwrap();
    assert_eq!(owner_prompt.always.as_ref().map(|offer| offer.count), Some(3));
    let older_prompt = pending.iter().find(|prompt| prompt.wait_id == "older").unwrap();
    assert!(older_prompt.always.is_none());
    assert!(older_prompt.allow_list.is_some());
    assert!(f.approvals.decide("owner", "allow", Some("always"), Some(BotApprovalSource::Person)));
    let owner_decision = owner_wait.await.unwrap();
    assert_eq!(owner_decision.answer, BotApprovalAnswer::AllowAlways);
    assert_eq!(owner_decision.source, BotApprovalSource::Person);
    let owner_input = settlement_for_decision(&f, &target, "Save", owner_decision.clone(), true, "requirements");
    let settlement = f.service.settle(owner_input.clone(), context_ok()).await.unwrap();
    assert!(settlement.publication.is_some());
    let older_decision = older_wait.await.unwrap();
    assert_eq!(
        older_decision,
        BotApprovalDecision {
            id: "new-older".to_owned(),
            authorization_fingerprint: "new-fp-older".to_owned(),
            answer: BotApprovalAnswer::Allow,
            source: BotApprovalSource::AllowList,
        }
    );
    assert_eq!(older_prepared.load(Ordering::SeqCst), 1);
    let older_input = settlement_for_decision(&f, &target, "Save", older_decision.clone(), false, "requirements");
    assert_eq!(f.service.settle(older_input.clone(), None).await.unwrap(), BotApprovalSettlement::default());
    let settled = [owner_input.decision, older_input.decision];
    assert_eq!(settled.iter().filter(|decision| decision.source == BotApprovalSource::Person).count(), 1);
    assert_eq!(settled.iter().filter(|decision| decision.source == BotApprovalSource::AllowList).count(), 1);
    assert_eq!(f.approvals.pending(Some("bot")).len(), 0);
    let rule = f.rules.list_bot(Some("bot")).unwrap()[0].clone();
    assert!(f.service.match_rule("bot", &target).await.unwrap().is_some());
    assert_eq!(rule.uses, 0);
    f.service.used("bot", &rule.id).await.unwrap();
    assert_eq!(
        f.rules.list_bot(Some("bot")).unwrap()[0].uses,
        1,
        "only the sibling matched the new rule; its actual binding records one use"
    );
}

/// ts: service integration: a lost publication acknowledgement keeps execution fresh and leaves history repairable
#[tokio::test]
async fn service_integration_a_lost_publication_acknowledgement_keeps_execution_fresh_and_leaves_history_repairable() {
    let f = Fixture::new();
    let target = site("docs.example", BotApprovalSiteAction::Click);
    seed_site_tallies(&f, &target).await;
    let consent_revision = f.rules.bot_consent_revision("bot", &target).unwrap();
    let prepare: PrepareAllowListRelease = Arc::new(|_| {
        let future: Pin<Box<dyn Future<Output = BotResult<Option<BotApprovalDecision>>> + Send>> =
            Box::pin(async { Ok(None) });
        future
    });
    let request = card_request("owner", &target, Some(3), &consent_revision, Some(prepare));
    let owner_wait = f.approvals.request(request);
    let pending = f.approvals.pending(Some("bot"));
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].always.as_ref().map(|offer| offer.count), Some(3));
    assert!(f.approvals.decide("owner", "allow", Some("always"), Some(BotApprovalSource::Person)));
    let owner_decision = owner_wait.await.unwrap();
    assert_eq!(owner_decision.answer, BotApprovalAnswer::AllowAlways);
    assert_eq!(owner_decision.source, BotApprovalSource::Person);
    f.store.set_fault(StoreFault::FailAfter);
    let input = settlement_for_decision(&f, &target, "Save", owner_decision, true, "requirements");
    let settled = f.service.settle(input, context_ok()).await.unwrap();
    assert_eq!(settled, BotApprovalSettlement::default());
    assert_eq!(f.approvals.pending(Some("bot")).len(), 0);
    assert!(f.rules.list_bot(Some("bot")).unwrap().len() == 1);
    assert!(f.service.match_rule("bot", &target).await.unwrap().is_some());
    assert_eq!(f.tallies.pending_publications("bot").await.unwrap().len(), 1);
    f.store.set_fault(StoreFault::None);
    f.service.reconcile("bot", Vec::new()).await.unwrap();
    assert_eq!(f.tallies.pending_publications("bot").await.unwrap().len(), 0);
    assert_eq!(f.rules.list_bot(Some("bot")).unwrap().len(), 1);
}

/// ts: service integration: late ${drift} drift at atomic first publication propagates the guard refusal and re-asks
#[tokio::test]
async fn service_integration_late_drift_drift_at_atomic_first_publication_propagates_the_guard_refusal_and_re_asks() {
    for drift in ["page", "rules"] {
        let f = Fixture::new();
        let target = site("docs.example", BotApprovalSiteAction::Click);
        let consent_revision = f.rules.bot_consent_revision("bot", &target).unwrap();
        let request = card_request("original", &target, Some(3), &consent_revision, None);
        let original_wait = f.approvals.request(request);
        assert_eq!(f.approvals.pending(Some("bot")).len(), 1);
        assert!(f.approvals.decide("original", "allow", Some("always"), Some(BotApprovalSource::Person)));
        let original_decision = original_wait.await.unwrap();
        assert_eq!(original_decision.answer, BotApprovalAnswer::AllowAlways);
        let input = settlement_for_decision(&f, &target, "Save", original_decision, true, "requirements");
        let state = Arc::new(Mutex::new(("page-1".to_owned(), Vec::<String>::new())));
        let state_for_hook = Arc::clone(&state);
        let drift_for_hook = drift.to_owned();
        f.store.set_before_update(move || {
            let mut state = state_for_hook.lock().unwrap();
            if drift_for_hook == "page" {
                state.0 = "page-2".to_owned();
            } else {
                state.1.push("custom.save".to_owned());
            }
        });
        let state_for_validate = Arc::clone(&state);
        let drift_for_validate = drift.to_owned();
        let validate: AssertCurrent = Arc::new(move || {
            let snapshot = state_for_validate.lock().unwrap().clone();
            let drift_name = drift_for_validate.clone();
            Box::pin(async move {
                if drift_name == "page" && snapshot.0 != "page-1" {
                    return Err(BotError::new("page changed"));
                }
                if drift_name == "rules" && !snapshot.1.is_empty() {
                    return Err(BotError::new("rules changed"));
                }
                Ok(())
            })
        });
        let error = f
            .service
            .settle(input, Some(BotApprovalSettlementContext { validate_publication: Some(validate) }))
            .await
            .unwrap_err();
        let expected = if drift == "page" { "page changed" } else { "rules changed" };
        assert!(error.message().contains(expected), "{}", error.message());
        let fresh_request = card_request("fresh", &target, Some(3), &consent_revision, None);
        let fresh_wait = f.approvals.request(fresh_request);
        let pending = f.approvals.pending(Some("bot"));
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].wait_id, "fresh");
        assert_ne!(pending[0].wait_id, "original");
        assert!(f.approvals.decide("fresh", "deny", None, None));
        assert_eq!(fresh_wait.await.unwrap().answer, BotApprovalAnswer::Deny);
        assert_eq!(f.rules.list_bot(Some("bot")).unwrap().len(), 0);
        assert!(f.service.match_rule("bot", &target).await.unwrap().is_none());
        assert_eq!(f.logs_len(), 0, "a validation refusal is not swallowed as ordinary persistence I/O");
    }
}

/// ts: service integration: Remove during own publication creates no entry, usage or sibling release
#[tokio::test]
async fn service_integration_remove_during_own_publication_creates_no_entry_usage_or_sibling_release() {
    let f = Fixture::new();
    let target = site("docs.example", BotApprovalSiteAction::Click);
    let consent_revision = f.rules.bot_consent_revision("bot", &target).unwrap();
    let release_calls = Arc::new(AtomicUsize::new(0));
    let release_calls_for_prepare = Arc::clone(&release_calls);
    let prepare: PrepareAllowListRelease = Arc::new(move |_| {
        let calls = Arc::clone(&release_calls_for_prepare);
        let future: Pin<Box<dyn Future<Output = BotResult<Option<BotApprovalDecision>>> + Send>> =
            Box::pin(async move {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok(Some(BotApprovalDecision {
                    id: "released".to_owned(),
                    authorization_fingerprint: "released-fp".to_owned(),
                    answer: BotApprovalAnswer::Allow,
                    source: BotApprovalSource::AllowList,
                }))
            });
        future
    });
    let request = card_request("original", &target, Some(3), &consent_revision, Some(prepare));
    let original_wait = f.approvals.request(request);
    let pending = f.approvals.pending(Some("bot"));
    assert_eq!(pending.len(), 1);
    assert!(f.approvals.decide("original", "allow", Some("always"), Some(BotApprovalSource::Person)));
    let original_decision = original_wait.await.unwrap();
    let rules_for_revoke = Arc::clone(&f.rules);
    f.store.set_after_update(move || {
        let rule = rules_for_revoke.list_bot(Some("bot")).unwrap().into_iter().next().expect("published rule");
        assert!(rules_for_revoke.revoke_bot("bot", &rule.id).unwrap());
    });
    let input = settlement_for_decision(&f, &target, "Save", original_decision.clone(), true, "requirements");
    assert_eq!(f.service.settle(input, context_ok()).await.unwrap(), BotApprovalSettlement::default());
    assert_eq!(release_calls.load(Ordering::SeqCst), 0);
    assert_eq!(f.rules.list_bot(Some("bot")).unwrap().len(), 0);
    let publication = f
        .tallies
        .publication("bot", &original_decision.id, &original_decision.authorization_fingerprint)
        .await
        .unwrap()
        .expect("publication receipt");
    assert_eq!(publication.status, BotApprovalPublicationStatus::Revoked);
    let fresh_request = card_request("fresh", &target, Some(3), &consent_revision, None);
    let fresh_wait = f.approvals.request(fresh_request);
    let pending = f.approvals.pending(Some("bot"));
    assert_eq!(pending.len(), 1);
    assert_ne!(pending[0].wait_id, "original");
    assert!(f.approvals.decide("fresh", "deny", None, None));
    assert_eq!(fresh_wait.await.unwrap().answer, BotApprovalAnswer::Deny);
    assert_eq!(f.rules.list_bot(Some("bot")).unwrap().len(), 0);
    assert!(f.service.match_rule("bot", &target).await.unwrap().is_none());
}
