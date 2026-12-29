//! The generation ports (`UsagePort`, `SpendingPort`, `LimitsPort`) over the stores here, the
//! `GET /usage` read view, and the `usage.json` / `usage-limits.json` stores with the options TS
//! gives them.

use std::path::PathBuf;
use std::sync::Arc;

use aiden_fs::{DataStore, DataStoreOptions};
use aiden_generation_core::contracts::{
    LimitNotice, LimitsPort, PortError, ResponseSpend, SpendingPort, SpendingStatusView, TurnUsageRecord,
    UsageLimitWaitView, UsageOwner, UsagePort,
};
use aiden_json::{Object, Value};

use crate::dispatch_ledger::{SpendingDispatchError, SpendingDispatchInput};
use crate::persistence::{StoreSeams, USAGE_FILE};
use crate::spending_core::SpendingOwner;
use crate::spending_service::{DispatchAdmission, SpendingService, is_reached, scope_of};
use crate::usage_limit_core::usage_limit_keys;
use crate::usage_limit_gate::UsageLimitGate;
use crate::usage_store::{
    USAGE_DATE_RANGES, UsageCostStatus, UsageDatabase, UsagePersistence, UsageRequestRecord, UsageRequestStatus,
    UsageStore, UsageTokens,
};

/// `usage-limits.json`.
pub const USAGE_LIMITS_FILE: &str = "usage-limits.json";

fn port_error(error: SpendingDispatchError) -> PortError {
    PortError(error.message)
}

fn spending_owner(owner: &UsageOwner) -> SpendingOwner {
    match owner {
        UsageOwner::Chat(id) => SpendingOwner::chat(id),
        UsageOwner::Bot(id) => SpendingOwner::bot(id),
    }
}

/// `usage.json` on the shared store: compact, as `usage-store.ts` writes it.
pub fn usage_store_file(root: impl Into<PathBuf>, seams: StoreSeams) -> DataStore<Value> {
    let options = DataStoreOptions {
        compact: true,
        sync_directory: seams.sync_directory,
        clock: seams.clock,
        ids: seams.ids,
        ..DataStoreOptions::default()
    };
    DataStore::at(USAGE_FILE, UsageDatabase::default().to_value(), root, options)
}

/// `usage-limits.json`: 512 KiB, 0600, compact, no rescue copy of a bad file
/// (`usage-limit-main.ts`).
pub fn usage_limits_store_file(root: impl Into<PathBuf>, seams: StoreSeams) -> DataStore<Value> {
    let mut empty = Object::new();
    empty.insert("version", Value::Number(1.0));
    empty.insert("entries", Value::Array(Vec::new()));
    let options = DataStoreOptions {
        max_bytes: Some(512 * 1024),
        file_mode: Some(0o600),
        compact: true,
        preserve_corrupt_file: false,
        sync_directory: seams.sync_directory,
        clock: seams.clock,
        ids: seams.ids,
        ..DataStoreOptions::default()
    };
    DataStore::at(USAGE_LIMITS_FILE, Value::Object(empty), root, options)
}

/// [`UsagePersistence`] on a [`DataStore`].
pub struct DataStoreUsagePersistence(pub DataStore<Value>);

impl std::fmt::Debug for DataStoreUsagePersistence {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DataStoreUsagePersistence").finish_non_exhaustive()
    }
}

impl UsagePersistence for DataStoreUsagePersistence {
    fn load(&self) -> Result<Option<Value>, String> {
        self.0.load().map(Some).map_err(|e| e.to_string())
    }
    fn save(&self, database: &UsageDatabase) -> Result<(), String> {
        self.0.save(database.to_value(), &|| true).map_err(|e| e.to_string())
    }
}

/// A finished turn as a usage record: the `chat` source, tokens as reported, cost unknown
/// (spend is recorded per response through [`SpendingPort`]).
pub fn turn_usage_record(record: &TurnUsageRecord) -> UsageRequestRecord {
    let total = record.input_tokens + record.output_tokens + record.cache_read_tokens + record.cache_write_tokens;
    UsageRequestRecord {
        timestamp: Some(record.finished_at),
        source: "chat".into(),
        provider_id: record.provider_id.clone(),
        provider_label: record.provider_id.clone(),
        model_id: record.model.clone(),
        model_label: record.model.clone(),
        local: false,
        status: UsageRequestStatus::Completed,
        tokens: Some(UsageTokens {
            input: record.input_tokens,
            output: record.output_tokens,
            cache_read: record.cache_read_tokens,
            cache_write: record.cache_write_tokens,
            cache_write_1h: None,
            reasoning: 0.0,
            total,
        }),
        cost_status: UsageCostStatus::Unavailable,
        cost_usd: None,
    }
}

impl UsagePort for UsageStore {
    fn record_turn(&self, record: &TurnUsageRecord) -> Result<(), PortError> {
        self.record(&turn_usage_record(record)).map_err(PortError)
    }
}

impl SpendingPort for SpendingService {
    fn record_response(&self, spend: &ResponseSpend) -> Result<(), PortError> {
        let input = SpendingDispatchInput {
            dispatch_id: spend.dispatch_id.clone(),
            owner: spending_owner(&spend.owner),
            provider_id: spend.provider_id.clone(),
            model_id: spend.model.clone(),
            counts: self.provider_counts(&spend.provider_id),
        };
        match self.before_dispatch(&input).map_err(port_error)? {
            DispatchAdmission::Recorded { .. } => Ok(()),
            DispatchAdmission::Admitted => self.after_dispatch(&input, Some(spend.cost_usd)).map_err(port_error),
        }
    }

    fn allow_more(&self, owner: &UsageOwner, _extra_usd: f64) -> Result<SpendingStatusView, PortError> {
        let (kind, id) = scope_of(owner);
        SpendingService::allow_more(self, kind, id)
            .map_err(port_error)?
            .ok_or_else(|| PortError("This chat or Bot has no spending limit.".into()))
    }

    fn has_dispatch_receipt(&self, dispatch_id: &str) -> bool {
        self.dispatch_receipt(dispatch_id).ok().flatten().is_some()
    }

    fn refusal(&self, owner: &UsageOwner) -> Result<Option<String>, PortError> {
        SpendingService::refusal(self, &spending_owner(owner), None).map_err(port_error)
    }
}

/// Turn admission: a reached spending limit first, then a provider usage limit this owner waits
/// on or that holds the provider or model.
#[derive(Clone)]
pub struct LimitsAdmission {
    /// The spending ledger.
    pub spending: Arc<SpendingService>,
    /// The usage-limit gate.
    pub gate: UsageLimitGate,
    /// Provider id → the name the app shows.
    pub provider_label: Arc<dyn Fn(&str) -> String + Send + Sync>,
}

impl std::fmt::Debug for LimitsAdmission {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LimitsAdmission").finish_non_exhaustive()
    }
}

impl LimitsPort for LimitsAdmission {
    fn check_admission(&self, owner: &UsageOwner, provider_id: &str, model: &str) -> Option<LimitNotice> {
        let (kind, id) = scope_of(owner);
        if let Ok(Some(view)) = self.spending.status(kind, id)
            && is_reached(&view)
        {
            return Some(LimitNotice::Spending(view));
        }
        if let Some(wait) = self.gate.waits().into_iter().find(|w| &w.owner == owner) {
            return Some(LimitNotice::UsageLimit(UsageLimitWaitView {
                owner: wait.owner,
                provider_label: wait.provider_label,
                model_id: wait.model_id,
                next_try_at: wait.next_try_at,
                reset_at: wait.reset_at,
                trying: wait.trying,
            }));
        }
        let (account, model_key) = usage_limit_keys(provider_id, model);
        let entry = self.gate.entry(&account).or_else(|| self.gate.entry(&model_key))?;
        Some(LimitNotice::UsageLimit(UsageLimitWaitView {
            owner: owner.clone(),
            provider_label: (self.provider_label)(provider_id),
            model_id: model.to_owned(),
            next_try_at: entry.next_try_at,
            reset_at: entry.reset_at,
            trying: false,
        }))
    }
}

/// `GET /usage?range=`: the summary `usage:getSummary` returns, as JSON. An unknown range reads
/// as `30d`.
pub fn usage_read(store: &UsageStore, range: Option<&str>) -> Result<Value, String> {
    let range = range.filter(|r| USAGE_DATE_RANGES.contains(r)).unwrap_or("30d");
    Ok(store.summary(range)?.to_value())
}
