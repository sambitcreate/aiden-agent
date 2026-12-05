//! port-of: main/services/spending-dispatch-ledger.test.ts
//!
//! TS pins `TZ`; Rust passes the zone. The SIGKILL case kills a child process in TS; here every
//! mutation is durable before it returns, so the child is modelled by a service that is dropped
//! without flushing at each checkpoint and a fresh one recovers from disk.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use aiden_core::Clock;
use aiden_json::Value;
use aiden_limits::dispatch_ledger::*;
use aiden_limits::js_record::JsRecord;
use aiden_limits::persistence::{DataStoreSpendingPersistence, StoreSeams, spending_store};
use aiden_limits::spending_core::{
    ScopeKind, SpendingDocument, SpendingOwner, SpendingOwnerScope, empty_spending_document,
};
use aiden_limits::spending_service::{
    DispatchAdmission, SpendingPersistence, SpendingService, SpendingServiceDependencies,
};
use aiden_limits::zone::{LocalZone, UTC, UsEastern};
use aiden_testkit::{FakeClock, TempRoot};

use crate::support::{json, utc};

fn now() -> f64 {
    utc(2026, 10, 3, 12, 0)
}

fn dispatch(id: &str, bot: &str) -> SpendingDispatchInput {
    SpendingDispatchInput {
        dispatch_id: id.into(),
        owner: SpendingOwner::bot_run(bot, &format!("run-{id}")),
        provider_id: "fixture-provider".into(),
        model_id: "fixture-model".into(),
        counts: true,
    }
}

fn code(result: Result<impl std::fmt::Debug, SpendingDispatchError>) -> DispatchErrorCode {
    result.unwrap_err().code
}

struct Fixture {
    root: TempRoot,
    settings: Arc<Mutex<Value>>,
}

struct Open {
    now: Arc<dyn Clock>,
    zone: Arc<dyn LocalZone>,
    sync: Option<aiden_fs::store::DirectorySync>,
}

impl Default for Open {
    fn default() -> Self {
        Self { now: Arc::new(FakeClock::new(now() as i64)), zone: Arc::new(UTC), sync: None }
    }
}

impl Fixture {
    fn new(settings: &str) -> Self {
        Self { root: TempRoot::new(), settings: Arc::new(Mutex::new(json(settings))) }
    }

    fn file(&self) -> std::path::PathBuf {
        self.root.path().join("spending.json")
    }

    fn open_with(&self, open: Open) -> SpendingService {
        let seams =
            StoreSeams { clock: open.now.clone(), ids: Arc::new(aiden_testkit::ids(7)), sync_directory: open.sync };
        let store = spending_store(self.root.path(), seams, false);
        let settings = self.settings.clone();
        SpendingService::new(SpendingServiceDependencies {
            persistence: Arc::new(DataStoreSpendingPersistence::new(store, false)),
            settings: Arc::new(move || Ok(Some(settings.lock().unwrap().clone()))),
            broadcast: Arc::new(|_| Ok(())),
            clock: open.now,
            zone: open.zone,
            on_error: None,
        })
    }

    fn open(&self) -> SpendingService {
        self.open_with(Open::default())
    }

    fn open_at(&self, at: f64) -> SpendingService {
        self.open_with(Open { now: Arc::new(FakeClock::new(at as i64)), ..Open::default() })
    }

    fn saved(&self) -> Value {
        json(&std::fs::read_to_string(self.file()).unwrap())
    }

    fn write(&self, value: &Value) {
        std::fs::write(self.file(), aiden_json::to_string(value)).unwrap();
    }
}

fn receipt<'a>(saved: &'a Value, id: &str) -> Option<&'a Value> {
    saved.get("dispatches")?.get(id)
}

fn state(saved: &Value, id: &str) -> Option<String> {
    receipt(saved, id)?.get("state")?.as_str().map(str::to_owned)
}

fn spent(service: &SpendingService, bot: &str) -> f64 {
    service.status(ScopeKind::Bot, bot).unwrap().unwrap().spent_usd
}

const DEFAULT: &str = r#"{"botMonthUsd":10,"routineRunUsd":1}"#;

/// ts: an intent is durable before dispatch, and recovery records the saved response once before any later request
#[test]
fn an_intent_is_durable_before_dispatch() {
    let f = Fixture::new(DEFAULT);
    let input = dispatch("checkpoint-1", "ada");
    f.open().before_dispatch(&input).unwrap();
    assert_eq!(state(&f.saved(), "checkpoint-1").as_deref(), Some("pending"));
    let recovered = f.open();
    assert_eq!(code(recovered.before_dispatch(&input)), DispatchErrorCode::Uncertain);
    assert_eq!(code(recovered.before_dispatch(&dispatch("checkpoint-2", "ada"))), DispatchErrorCode::Uncertain);
    recovered.after_dispatch(&input, Some(1.2)).unwrap();
    recovered.after_dispatch(&input, Some(1.2)).unwrap();
    assert_eq!(spent(&recovered, "ada"), 1.2);
    assert_eq!(f.saved().get("runs").unwrap().get("run-checkpoint-1").unwrap().as_f64(), Some(1.2));
    assert_eq!(f.open().before_dispatch(&input).unwrap(), DispatchAdmission::Recorded { cost_usd: 1.2 });
    let other = SpendingDispatchInput { owner: input.owner.clone(), ..dispatch("checkpoint-2", "ada") };
    assert_eq!(code(recovered.before_dispatch(&other)), DispatchErrorCode::Limit);
    assert_eq!(code(recovered.after_dispatch(&input, Some(0.2))), DispatchErrorCode::Conflict);
    let different = SpendingDispatchInput { model_id: "different".into(), ..input.clone() };
    assert_eq!(code(recovered.before_dispatch(&different)), DispatchErrorCode::Conflict);
    assert_eq!(receipt(&f.saved(), "checkpoint-1").unwrap().get("costUsd").unwrap().as_f64(), Some(1.2));
}

/// ts: concurrent dispatches cannot bypass one unresolved Bot budget, while unrelated Bots remain independent
#[test]
fn concurrent_dispatches_cannot_bypass_one_unresolved_bot_budget() {
    let f = Fixture::new(DEFAULT);
    let spending = Arc::new(f.open());
    let outcomes: Vec<Result<DispatchAdmission, SpendingDispatchError>> = std::thread::scope(|scope| {
        let handles: Vec<_> = ["a", "b"]
            .into_iter()
            .map(|id| {
                let spending = spending.clone();
                scope.spawn(move || spending.before_dispatch(&dispatch(id, "ada")))
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    assert_eq!(outcomes.iter().filter(|o| o.is_ok()).count(), 1);
    assert_eq!(
        outcomes.iter().filter(|o| o.as_ref().is_err_and(|e| e.code == DispatchErrorCode::Uncertain)).count(),
        1
    );
    spending.before_dispatch(&dispatch("c", "other")).unwrap();
    assert_eq!(f.saved().get("dispatches").unwrap().as_object().unwrap().len(), 2);
}

fn scope(bot: &str, run: Option<&str>) -> SpendingOwnerScope {
    SpendingOwnerScope { kind: ScopeKind::Bot, id: bot.into(), run: run.map(str::to_owned) }
}

/// ts: delegated usage charges recipient and root once, and either run/month budget refuses later requests
#[test]
fn delegated_usage_charges_recipient_and_root_once() {
    let f = Fixture::new(r#"{"botMonthUsd":5,"routineRunUsd":1}"#);
    let spending = f.open();
    let input = SpendingDispatchInput {
        owner: SpendingOwner::bot_run("bea", "recipient-run").with_budget_scopes(vec![
            scope("ada", Some("root-run")),
            scope("ada", Some("root-run")),
            scope("bea", Some("recipient-run")),
        ]),
        ..dispatch("peer-1", "bea")
    };
    spending.before_dispatch(&input).unwrap();
    assert_eq!(code(spending.before_dispatch(&dispatch("root-other", "ada"))), DispatchErrorCode::Uncertain);
    spending.after_dispatch(&input, Some(1.1)).unwrap();
    assert_eq!(spent(&spending, "ada"), 1.1);
    assert_eq!(spent(&spending, "bea"), 1.1);
    let saved = f.saved();
    assert_eq!(saved.get("runs").unwrap().get("recipient-run").unwrap().as_f64(), Some(1.1));
    assert_eq!(saved.get("runs").unwrap().get("root-run").unwrap().as_f64(), Some(1.1));
    let peer2 = SpendingDispatchInput {
        dispatch_id: "peer-2".into(),
        owner: SpendingOwner::bot("cee").with_budget_scopes(vec![scope("ada", Some("root-run"))]),
        ..input.clone()
    };
    assert_eq!(code(spending.before_dispatch(&peer2)), DispatchErrorCode::Limit);
    spending.before_dispatch(&dispatch("independent", "cee")).unwrap();
}

/// ts: a priced failed response counts, but interrupted unknown usage remains fenced instead of fabricated zero
#[test]
fn a_priced_failed_response_counts_but_unknown_usage_stays_fenced() {
    let f = Fixture::new(DEFAULT);
    let spending = f.open();
    let first = dispatch("failed", "ada");
    spending.before_dispatch(&first).unwrap();
    spending.after_dispatch(&first, Some(0.3)).unwrap();
    let interrupted = dispatch("interrupted", "ada");
    spending.before_dispatch(&interrupted).unwrap();
    assert_eq!(code(spending.after_dispatch(&interrupted, None)), DispatchErrorCode::Uncertain);
    assert_eq!(code(f.open().before_dispatch(&dispatch("later", "ada"))), DispatchErrorCode::Uncertain);
    assert_eq!(spent(&spending, "ada"), 0.3);
    assert!(receipt(&f.saved(), "interrupted").unwrap().get("costUsd").is_none());
    let free = SpendingDispatchInput { counts: false, ..dispatch("local", "local-bot") };
    spending.before_dispatch(&free).unwrap();
    spending.after_dispatch(&free, None).unwrap();
    assert_eq!(receipt(&f.saved(), "local").unwrap().get("costUsd").unwrap().as_f64(), Some(0.0));
}

/// ts: a post-publication failure reconciles receipts instead of dispatching or charging twice
#[test]
fn a_post_publication_failure_reconciles_receipts() {
    let f = Fixture::new(DEFAULT);
    let fail = Arc::new(AtomicBool::new(true));
    let flag = fail.clone();
    let spending = f.open_with(Open {
        sync: Some(Arc::new(move |_path: &std::path::Path| {
            if flag.swap(false, Ordering::SeqCst) {
                return Err(std::io::Error::other("synthetic fsync failure"));
            }
            Ok(())
        })),
        ..Open::default()
    });
    let input = dispatch("rename-committed", "ada");
    assert_eq!(code(spending.before_dispatch(&input)), DispatchErrorCode::Storage);
    assert_eq!(state(&f.saved(), "rename-committed").as_deref(), Some("pending"));
    assert_eq!(code(spending.before_dispatch(&input)), DispatchErrorCode::Uncertain);
    fail.store(true, Ordering::SeqCst);
    assert_eq!(code(spending.after_dispatch(&input, Some(0.7))), DispatchErrorCode::Storage);
    assert_eq!(state(&f.saved(), "rename-committed").as_deref(), Some("recorded"));
    spending.after_dispatch(&input, Some(0.7)).unwrap();
    assert_eq!(spent(&spending, "ada"), 0.7);
    assert_eq!(spending.before_dispatch(&input).unwrap(), DispatchAdmission::Recorded { cost_usd: 0.7 });
}

/// ts: legacy balances migrate without inventing old dispatch receipts, and older routine balances are not evicted
#[test]
fn legacy_balances_migrate_without_inventing_receipts() {
    let f = Fixture::new(r#"{"botMonthUsd":100,"routineRunUsd":1}"#);
    f.write(&json(
        r#"{"version":1,"chats":{},"bots":{"ada":{"period":"2026-11-01","spentUsd":2,"extraUsd":0}},"botLimits":{},"runs":{"old":1.2}}"#,
    ));
    let spending = f.open();
    spending.before_dispatch(&dispatch("new", "ada")).unwrap();
    spending.after_dispatch(&dispatch("new", "ada"), Some(0.3)).unwrap();
    let migrated = f.saved();
    assert_eq!(migrated.get("version").unwrap().as_f64(), Some(2.0));
    let ids: Vec<&String> = migrated.get("dispatches").unwrap().as_object().unwrap().keys().collect();
    assert_eq!(ids, ["new"]);
    assert_eq!(spent(&spending, "ada"), 2.3);
    for i in 0..501 {
        spending.record(&SpendingOwner::bot_run("ada", &format!("recent-{i}")), 0.001).unwrap();
    }
    let recovered = f.open();
    let resume = SpendingDispatchInput { owner: SpendingOwner::bot_run("ada", "old"), ..dispatch("old-resume", "ada") };
    assert_eq!(code(recovered.before_dispatch(&resume)), DispatchErrorCode::Limit);
    assert_eq!(f.saved().get("runs").unwrap().get("old").unwrap().as_f64(), Some(1.2));
}

/// ts: delayed prior-month answers keep their dispatch month and cannot erase this month's spend
#[test]
fn delayed_prior_month_answers_keep_their_dispatch_month() {
    let clock = Arc::new(FakeClock::new(utc(2026, 9, 31, 23, 0) as i64));
    let f = Fixture::new(r#"{"botMonthUsd":10}"#);
    let spending = f.open_with(Open { now: clock.clone(), ..Open::default() });
    let input = dispatch("late-october", "ada");
    spending.before_dispatch(&input).unwrap();
    clock.set_now_ms(utc(2026, 10, 1, 1, 0) as i64);
    spending.record(&SpendingOwner::bot("ada"), 2.0).unwrap();
    spending.after_dispatch(&input, Some(0.7)).unwrap();
    assert_eq!(spent(&spending, "ada"), 2.0);
    assert_eq!(spent(&f.open_at(utc(2026, 9, 31, 23, 0)), "ada"), 0.7);
}

/// ts: dispatch freezes each recipient/root billing period across timezone, settings and process restarts
#[test]
fn dispatch_freezes_each_billing_period() {
    let f = Fixture::new(r#"{"botMonthUsd":10,"monthStartDay":1}"#);
    let input = SpendingDispatchInput {
        owner: SpendingOwner::bot_run("bea", "recipient").with_budget_scopes(vec![scope("ada", Some("root"))]),
        ..dispatch("timezone-boundary", "bea")
    };
    f.open_at(utc(2026, 10, 1, 0, 30)).before_dispatch(&input).unwrap();
    assert_eq!(
        aiden_json::to_string(receipt(&f.saved(), "timezone-boundary").unwrap().get("billingPeriods").unwrap()),
        r#"{"bea":"2026-11-01","ada":"2026-11-01"}"#
    );
    *f.settings.lock().unwrap() = json(r#"{"botMonthUsd":10,"monthStartDay":15}"#);
    f.open_with(Open {
        now: Arc::new(FakeClock::new(utc(2026, 10, 1, 1, 0) as i64)),
        zone: Arc::new(UsEastern),
        sync: None,
    })
    .after_dispatch(&input, Some(0.7))
    .unwrap();
    let saved = f.saved();
    let mut rows: Vec<(String, String, f64)> = saved
        .get("botPeriods")
        .unwrap()
        .as_object()
        .unwrap()
        .values()
        .map(|r| {
            (
                r.get("botId").unwrap().as_str().unwrap().to_owned(),
                r.get("period").unwrap().as_str().unwrap().to_owned(),
                r.get("spentUsd").unwrap().as_f64().unwrap(),
            )
        })
        .collect();
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(rows, vec![("ada".into(), "2026-11-01".into(), 0.7), ("bea".into(), "2026-11-01".into(), 0.7)]);
    *f.settings.lock().unwrap() = json(r#"{"botMonthUsd":10,"monthStartDay":1}"#);
    let recovered = f.open_at(utc(2026, 10, 1, 1, 0));
    assert_eq!(spent(&recovered, "ada"), 0.7);
    assert_eq!(spent(&recovered, "bea"), 0.7);
}

/// ts: a legacy pending receipt without its original period cannot invent billing certainty
#[test]
fn a_legacy_pending_receipt_cannot_invent_billing_certainty() {
    let f = Fixture::new(DEFAULT);
    let input = dispatch("legacy-no-period", "ada");
    f.open().before_dispatch(&input).unwrap();
    let mut legacy = f.saved();
    legacy
        .as_object_mut()
        .unwrap()
        .get_mut("dispatches")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .get_mut("legacy-no-period")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .remove("billingPeriods");
    f.write(&legacy);
    let recovered = f.open();
    assert_eq!(code(recovered.after_dispatch(&input, Some(0.7))), DispatchErrorCode::Uncertain);
    assert_eq!(spent(&recovered, "ada"), 0.0);
    assert_eq!(state(&f.saved(), "legacy-no-period").as_deref(), Some("pending"));
    recovered
        .acknowledge_uncertain(&issue_spending_unknown_acknowledgement("legacy-no-period", &input.owner).unwrap())
        .unwrap();
    assert_eq!(state(&f.saved(), "legacy-no-period").as_deref(), Some("acknowledged_unknown"));
    assert!(receipt(&f.saved(), "legacy-no-period").unwrap().get("costUsd").is_none());
}

/// ts: malformed or future saved money fails closed and is not replaced by an empty ledger
#[test]
fn malformed_or_future_saved_money_fails_closed() {
    let f = Fixture::new(DEFAULT);
    let corrupt = json(
        r#"{"version":2,"chats":{"c":{"spentUsd":"unknown","extraUsd":0}},"bots":{},"botLimits":{},"runs":{},"dispatches":{}}"#,
    );
    f.write(&corrupt);
    assert_eq!(code(f.open().before_dispatch(&dispatch("no-send", "ada"))), DispatchErrorCode::Storage);
    assert_eq!(f.saved(), corrupt);
    let mut future = corrupt.as_object().unwrap().clone();
    future.insert("version", Value::Number(3.0));
    assert_eq!(
        parse_durable_spending_document(Some(&Value::Object(future))).unwrap_err().code,
        DispatchErrorCode::Storage
    );
}

/// ts: a full journal refuses fresh identities without forgetting a previously consumed identity
#[test]
fn a_full_journal_refuses_fresh_identities() {
    let f = Fixture::new(DEFAULT);
    let input = SpendingDispatchInput { counts: false, ..dispatch("oldest", "ada") };
    let mut journal = SpendingDocument { version: 2, dispatches: Some(JsRecord::new()), ..empty_spending_document() };
    let dispatches = journal.dispatches.as_mut().unwrap();
    for index in 0..20_000 {
        let id = if index == 0 { "oldest".to_owned() } else { format!("receipt-{index}") };
        dispatches.insert(
            id.clone(),
            SpendingDispatchReceipt {
                input: SpendingDispatchInput { dispatch_id: id, ..input.clone() },
                started_at: now(),
                month_start_day: 1,
                billing_periods: None,
                state: DispatchState::Recorded,
                cost_usd: Some(0.0),
                finished_at: Some(now()),
                acknowledged_at: None,
                acknowledged_before_cost: false,
            },
        );
    }
    std::fs::write(f.file(), journal.to_json()).unwrap();
    let spending = f.open();
    assert_eq!(code(spending.before_dispatch(&dispatch("never-reused", "ada"))), DispatchErrorCode::Capacity);
    assert_eq!(spending.before_dispatch(&input).unwrap(), DispatchAdmission::Recorded { cost_usd: 0.0 });
    assert_eq!(f.saved().get("dispatches").unwrap().as_object().unwrap().len(), 20_000);
}

struct BlockingPersistence {
    entered: Mutex<Option<mpsc::Sender<()>>>,
    release: Mutex<mpsc::Receiver<()>>,
}

impl SpendingPersistence for BlockingPersistence {
    fn load(&self) -> Result<Option<Value>, String> {
        Ok(None)
    }

    fn save(&self, _document: &SpendingDocument) -> Result<(), String> {
        if let Some(entered) = self.entered.lock().unwrap().take() {
            entered.send(()).unwrap();
        }
        self.release.lock().unwrap().recv().unwrap();
        Err("disk full".into())
    }
}

/// ts: a blocked or rejected intent publication cannot reach the provider
#[test]
fn a_blocked_or_rejected_intent_publication_cannot_reach_the_provider() {
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let spending = SpendingService::new(SpendingServiceDependencies {
        persistence: Arc::new(BlockingPersistence {
            entered: Mutex::new(Some(entered_tx)),
            release: Mutex::new(release_rx),
        }),
        settings: Arc::new(|| Ok(Some(json("{}")))),
        broadcast: Arc::new(|_| Ok(())),
        clock: Arc::new(FakeClock::new(now() as i64)),
        zone: Arc::new(UTC),
        on_error: None,
    });
    let asked = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let send = scope.spawn(|| {
            let result = spending.before_dispatch(&dispatch("disk-full", "ada"));
            if result.is_ok() {
                asked.fetch_add(1, Ordering::SeqCst);
            }
            result
        });
        entered_rx.recv().unwrap();
        assert_eq!(asked.load(Ordering::SeqCst), 0);
        release_tx.send(()).unwrap();
        assert_eq!(send.join().unwrap().unwrap_err().code, DispatchErrorCode::Storage);
    });
    assert_eq!(asked.load(Ordering::SeqCst), 0);
}

/// ts: SIGKILL at intent, saved-response and charge boundaries never sends an uncertain request again
#[test]
fn sigkill_at_each_boundary_never_sends_an_uncertain_request_again() {
    let f = Fixture::new(DEFAULT);
    for stage in ["intent", "response", "charged"] {
        let input = dispatch(&format!("killed-{stage}"), &format!("bot-{stage}"));
        let marker = f.root.path().join(format!("spending.json.{stage}.response"));
        {
            let child = f.open();
            child.before_dispatch(&input).unwrap();
            if stage != "intent" {
                std::fs::write(&marker, "1.2").unwrap();
            }
            if stage == "charged" {
                child.after_dispatch(&input, Some(1.2)).unwrap();
            }
            // Killed here: dropped without flushing.
        }
        let recovered = f.open();
        if stage == "charged" {
            assert_eq!(recovered.before_dispatch(&input).unwrap(), DispatchAdmission::Recorded { cost_usd: 1.2 });
        } else {
            assert_eq!(code(recovered.before_dispatch(&input)), DispatchErrorCode::Uncertain);
            if stage == "response" {
                let cost: f64 = std::fs::read_to_string(&marker).unwrap().parse().unwrap();
                recovered.after_dispatch(&input, Some(cost)).unwrap();
                recovered.after_dispatch(&input, Some(cost)).unwrap();
            }
        }
        if stage != "intent" {
            assert_eq!(spent(&recovered, &input.owner.scope.id), 1.2);
        }
    }
}

/// ts: only an exact host-issued person acknowledgement permits a new attempt; unknown evidence and known caps survive
#[test]
fn only_an_exact_host_issued_acknowledgement_permits_a_new_attempt() {
    let f = Fixture::new(r#"{"botMonthUsd":1}"#);
    let spending = f.open();
    let input = dispatch("unknown-person-resume", "ada");
    spending.record(&SpendingOwner::bot("ada"), 0.7).unwrap();
    spending.before_dispatch(&input).unwrap();
    assert_eq!(
        code(spending.acknowledge_uncertain(&SpendingUnknownAcknowledgement::untrusted(&input.dispatch_id))),
        DispatchErrorCode::Invalid
    );
    let wrong = issue_spending_unknown_acknowledgement(&input.dispatch_id, &SpendingOwner::bot("other")).unwrap();
    assert_eq!(code(spending.acknowledge_uncertain(&wrong)), DispatchErrorCode::Conflict);
    assert_eq!(spending.pending_dispatch(&input.owner).unwrap().unwrap().dispatch_id, input.dispatch_id);
    spending
        .acknowledge_uncertain(&issue_spending_unknown_acknowledgement(&input.dispatch_id, &input.owner).unwrap())
        .unwrap();
    let recovered = f.open();
    assert_eq!(recovered.pending_dispatch(&input.owner).unwrap(), None);
    let saved = f.saved();
    assert_eq!(state(&saved, &input.dispatch_id).as_deref(), Some("acknowledged_unknown"));
    assert!(receipt(&saved, &input.dispatch_id).unwrap().get("costUsd").is_none());
    assert_eq!(spent(&recovered, "ada"), 0.7, "acknowledgement never fabricates a price");
    assert_eq!(
        recovered.status(ScopeKind::Bot, "ada").unwrap().unwrap().extra_usd,
        0.0,
        "it does not grant more funds"
    );
    assert_eq!(code(recovered.before_dispatch(&input)), DispatchErrorCode::Uncertain);
    let next = dispatch("new-person-authorized-attempt", "ada");
    recovered.before_dispatch(&next).unwrap();
    recovered.after_dispatch(&next, Some(0.4)).unwrap();
    assert_eq!(code(recovered.before_dispatch(&dispatch("cap-still-applies", "ada"))), DispatchErrorCode::Limit);
    recovered.after_dispatch(&input, Some(0.2)).unwrap();
    recovered.after_dispatch(&input, Some(0.2)).unwrap();
    assert_eq!(aiden_json::js_round(spent(&recovered, "ada") * 100.0), 130.0);
    assert_eq!(receipt(&f.saved(), &input.dispatch_id).unwrap().get("acknowledgedAt").unwrap().as_f64(), Some(now()));
}
