//! Byte-compatible ledgers. A fixed scenario runs through the real services on the real
//! `DataStore` files; the bytes written must match the committed
//! `rust/parity/fixtures/providers/rust-written/` files, which
//! `rust/tools/ts-fixtures/providers/ledger-loader.mjs` checks the TS loaders accept unchanged
//! (no quarantine, no rewrite). A missing file is written; delete the folder to regenerate.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "golden tests fail loudly on malformed fixtures")]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_json::Value;
use aiden_limits::dispatch_ledger::SpendingDispatchInput;
use aiden_limits::persistence::{DataStoreSpendingPersistence, StoreSeams, spending_store};
use aiden_limits::ports::{DataStoreUsagePersistence, usage_read, usage_store_file};
use aiden_limits::spending_core::{ScopeKind, SpendingOwner};
use aiden_limits::spending_service::{SpendingService, SpendingServiceDependencies};
use aiden_limits::usage_store::{
    UsageCostStatus, UsageRequestRecord, UsageRequestStatus, UsageStore, UsageStoreOptions, UsageTokens,
};
use aiden_limits::zone::{UTC, days_from_civil};
use aiden_testkit::{FakeClock, SequentialIds, TempRoot};

const NOW: i64 = (days_from_civil(2026, 11, 10) * 86_400 + 12 * 3_600) * 1_000;

fn written() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../parity/fixtures/providers/rust-written")
}

fn seams() -> StoreSeams {
    StoreSeams { clock: Arc::new(FakeClock::new(NOW)), ids: Arc::new(SequentialIds::new(7, 1)), sync_directory: None }
}

fn golden(name: &str, actual: &str) {
    let path = written().join(name);
    if let Ok(expected) = std::fs::read_to_string(&path) {
        assert_eq!(actual, expected, "{name} differs from the committed golden; delete it to regenerate");
    } else {
        std::fs::create_dir_all(written()).unwrap();
        std::fs::write(&path, actual).unwrap();
    }
}

fn read(root: &Path, name: &str) -> String {
    std::fs::read_to_string(root.join(name)).unwrap()
}

fn dispatch(id: &str, owner: SpendingOwner) -> SpendingDispatchInput {
    SpendingDispatchInput {
        dispatch_id: id.into(),
        owner,
        provider_id: "anthropic".into(),
        model_id: "claude-opus-4-5".into(),
        counts: true,
    }
}

#[test]
fn spending_ledger_with_receipts_and_allow_more_is_written_as_ts_writes_it() {
    let root = TempRoot::new();
    let persistence = DataStoreSpendingPersistence::new(spending_store(root.path(), seams(), true), true);
    let spending = SpendingService::new(SpendingServiceDependencies {
        persistence: Arc::new(persistence),
        settings: Arc::new(|| {
            Ok(Some(aiden_json::parse(r#"{"chatUsd":1,"botMonthUsd":5,"routineRunUsd":2}"#).unwrap()))
        }),
        broadcast: Arc::new(|_| Ok(())),
        clock: Arc::new(FakeClock::new(NOW)),
        zone: Arc::new(UTC),
        on_error: None,
    });
    for (id, owner, cost) in [
        ("chat-1:turn-1", SpendingOwner::chat("chat-1"), 0.4),
        ("chat-1:turn-2", SpendingOwner::chat("chat-1"), 0.7),
        ("ada:run-1:step-1", SpendingOwner::bot_run("ada", "run-1"), 0.25),
        ("ada:run-1:step-2", SpendingOwner::bot_run("ada", "run-1"), 1.125),
    ] {
        let input = dispatch(id, owner);
        spending.before_dispatch(&input).unwrap();
        spending.after_dispatch(&input, Some(cost)).unwrap();
    }
    // A dispatch with no answer yet stays pending in the receipts.
    spending.before_dispatch(&dispatch("ada:run-2:step-1", SpendingOwner::bot_run("ada", "run-2"))).unwrap();
    assert!(spending.allow_more(ScopeKind::Chat, "chat-1").unwrap().is_some());
    spending.set_bot_limit("ada", Some(Some(3.0))).unwrap();
    spending.flush();
    golden("spending.json", &read(root.path(), "spending.json"));
}

fn usage_record(
    at: i64,
    provider: &str,
    model: &str,
    local: bool,
    tokens: Option<UsageTokens>,
    cost: Option<f64>,
    source: &str,
) -> UsageRequestRecord {
    UsageRequestRecord {
        timestamp: Some(at as f64),
        source: source.into(),
        provider_id: provider.into(),
        provider_label: provider.into(),
        model_id: model.into(),
        model_label: model.into(),
        local,
        status: UsageRequestStatus::Completed,
        tokens,
        cost_status: if local {
            UsageCostStatus::NotApplicable
        } else if cost.is_some() {
            UsageCostStatus::Reported
        } else {
            UsageCostStatus::Unavailable
        },
        cost_usd: cost,
    }
}

fn tokens(input: f64, output: f64, cache_read: f64) -> Option<UsageTokens> {
    Some(UsageTokens {
        input,
        output,
        cache_read,
        cache_write: 0.0,
        cache_write_1h: Some(0.0),
        reasoning: 0.0,
        total: input + output + cache_read,
    })
}

/// The record `ledger-loader.mjs` adds on the TS side (`usage-next.json`).
fn next_record() -> UsageRequestRecord {
    usage_record(NOW, "anthropic", "claude-opus-4-5", false, tokens(10.0, 5.0, 0.0), Some(0.01), "subagent")
}

#[test]
fn usage_database_is_written_as_ts_writes_it_and_reads_back_the_same_summary() {
    let root = TempRoot::new();
    let store = || {
        UsageStore::new(
            Arc::new(DataStoreUsagePersistence(usage_store_file(root.path(), seams()))),
            Arc::new(FakeClock::new(NOW)),
            Arc::new(UTC),
            UsageStoreOptions::default(),
        )
    };
    let usage = store();
    let day = 86_400_000;
    usage
        .record(&usage_record(
            NOW - 2 * day,
            "anthropic",
            "claude-opus-4-5",
            false,
            tokens(1200.0, 300.0, 800.0),
            Some(0.0425),
            "chat",
        ))
        .unwrap();
    usage.record(&usage_record(NOW - day, "ollama", "llama3.2", true, tokens(400.0, 90.0, 0.0), None, "chat")).unwrap();
    usage.record(&usage_record(NOW, "openai", "gpt-5", false, None, None, "cache-warm")).unwrap();
    usage
        .record(&usage_record(NOW, "anthropic", "claude-opus-4-5", false, tokens(50.0, 20.0, 0.0), Some(0.002), "chat"))
        .unwrap();
    golden("usage.json", &read(root.path(), "usage.json"));
    golden("usage-summary.json", &aiden_json::to_string(&usage_read(&usage, Some("all")).unwrap()));

    let reopened = store();
    reopened.record(&next_record()).unwrap();
    golden("usage-next.json", &read(root.path(), "usage.json"));
    assert!(matches!(usage_read(&reopened, Some("7d")).unwrap(), Value::Object(_)));
}
