//! Spending, usage and turn admission for v0.1 (`spending-main.ts`, `usage-store.ts`).
//!
//! The spending ledger is `userData/spending.json` and usage is `userData/usage.json`, both on
//! `aiden-limits`' stores with the TS options. Admission refuses a turn whose chat reached its
//! spending limit (Settings → Context & Limits, `settings.json` `settings.spendingLimits`). Provider
//! usage-limit waits (`usage-limits.json`) need the gate's timers and land with Bots (v0.3).
//! Bot months read local time; Bots are outside v0.1, so the zone is UTC.

use std::path::Path;
use std::sync::Arc;

use aiden_config::PortableConfigStores;
use aiden_core::{Clock, IdSource};
use aiden_generation_core::contracts::{LimitNotice, LimitsPort, UsageOwner};
use aiden_limits::persistence::{DataStoreSpendingPersistence, StoreSeams, spending_store};
use aiden_limits::ports::{DataStoreUsagePersistence, usage_store_file};
use aiden_limits::spending_service::{SpendingService, SpendingServiceDependencies, is_reached, scope_of};
use aiden_limits::usage_store::{UsageStore, UsageStoreOptions};
use aiden_limits::zone::UTC;

/// The ledger, the usage store and admission over them.
#[derive(Clone)]
pub struct Limits {
    /// `spending.json`.
    pub spending: Arc<SpendingService>,
    /// `usage.json`.
    pub usage: Arc<UsageStore>,
}

impl std::fmt::Debug for Limits {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Limits").finish_non_exhaustive()
    }
}

impl Limits {
    /// Opens the stores under `user_data`; `stores.settings` (`settings.json`) is read at every check.
    pub fn open(
        user_data: &Path,
        stores: Arc<PortableConfigStores>,
        clock: Arc<dyn Clock>,
        ids: Arc<dyn IdSource>,
    ) -> Self {
        let seams = StoreSeams { clock: clock.clone(), ids, sync_directory: None };
        let persistence = DataStoreSpendingPersistence::new(spending_store(user_data, seams.clone(), true), true);
        let spending = SpendingService::new(SpendingServiceDependencies {
            persistence: Arc::new(persistence),
            settings: Arc::new(move || {
                let doc = stores.settings.load().map_err(|e| e.to_string())?;
                Ok(doc.get("settings").and_then(|s| s.get("spendingLimits")).cloned())
            }),
            broadcast: Arc::new(|_| Ok(())),
            clock: clock.clone(),
            zone: Arc::new(UTC),
            on_error: None,
        });
        let usage = UsageStore::new(
            Arc::new(DataStoreUsagePersistence(usage_store_file(user_data, seams))),
            clock,
            Arc::new(UTC),
            UsageStoreOptions::default(),
        );
        Self { spending: Arc::new(spending), usage: Arc::new(usage) }
    }
}

impl LimitsPort for Limits {
    fn check_admission(&self, owner: &UsageOwner, _provider_id: &str, _model: &str) -> Option<LimitNotice> {
        let (kind, id) = scope_of(owner);
        match self.spending.status(kind, id) {
            Ok(Some(view)) if is_reached(&view) => Some(LimitNotice::Spending(view)),
            _ => None,
        }
    }
}
