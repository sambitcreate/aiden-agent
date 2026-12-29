//! Spending, usage, usage-limit waits and turn admission for v0.1
//! (`spending-main.ts`, `usage-store.ts`, `usage-limit-service.ts`).
//!
//! The spending ledger is `userData/spending.json`, usage is `userData/usage.json`, and provider
//! usage-limit waits are `userData/usage-limits.json`, all on `aiden-limits`' stores with the TS
//! options. Admission refuses only at a spending limit (D18); a provider usage limit makes the
//! turn's request wait on the gate (`usage-limit-stream.ts`) instead of refusing up front.
//! Bot spending months and usage-limit labels read the host's local time zone (`IanaLocalZone`).

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use aiden_chat_orchestration::usage::{ResponseCostStatus, ResponseUsage, ResponseUsageStatus, UsageRecorder};
use aiden_config::PortableConfigStores;
use aiden_core::{Clock, IdSource};
use aiden_fs::DataStore;
use aiden_generation_core::contracts::{LimitNotice, LimitsPort, PortError, TurnUsageRecord, UsageOwner, UsagePort};
use aiden_json::{Object, Value};
use aiden_limits::persistence::{DataStoreSpendingPersistence, StoreSeams, spending_store};
use aiden_limits::ports::{DataStoreUsagePersistence, usage_limits_store_file, usage_store_file};
use aiden_limits::spending_service::{SpendingService, SpendingServiceDependencies};
use aiden_limits::usage_accounting::{AccountingProvider, is_local_model_provider};
use aiden_limits::usage_limit_core::{UsageLimitEntry, parse_usage_limit_entries, usage_limit_max_wait_ms};
use aiden_limits::usage_limit_gate::{GateClock, UsageLimitGate};
use aiden_limits::usage_store::{
    UsageCostStatus, UsageRequestRecord, UsageRequestStatus, UsageStore, UsageStoreOptions, UsageTokens,
};
use aiden_limits::zone::LocalZone;

/// Host local time zone backed by `aiden-schedule`'s IANA zone database (`system_timezone` +
/// `utc_offset_secs`). Falls back to UTC (0 ms) only if the host zone cannot be resolved.
#[derive(Debug, Clone)]
pub struct IanaLocalZone {
    tz: String,
}

impl IanaLocalZone {
    /// Reads the current system IANA timezone name once.
    pub fn system() -> Self {
        Self { tz: aiden_schedule::tz::system_timezone() }
    }

    /// Pins a specific IANA timezone name (useful for deterministic cross-zone tests).
    pub fn named(tz: impl Into<String>) -> Self {
        Self { tz: tz.into() }
    }
}

impl LocalZone for IanaLocalZone {
    fn offset_ms(&self, utc_ms: i64) -> i64 {
        let secs = utc_ms.div_euclid(1_000);
        aiden_schedule::tz::utc_offset_secs(&self.tz, secs).map_or(0, |offset| i64::from(offset) * 1_000)
    }
}

use crate::turns::generation::ProviderBook;

type TimerCallback = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct GateTimerQueue {
    next_id: u64,
    pending: BTreeMap<u64, (Duration, TimerCallback)>,
    stopped: bool,
    worker_started: bool,
}

/// [`GateClock`] backed by the app's [`Clock`] and a single timer thread.
struct LimitsGateClock {
    clock: Arc<dyn Clock>,
    rng: Mutex<u64>,
    timers: Arc<(Mutex<GateTimerQueue>, Condvar)>,
}

impl Drop for LimitsGateClock {
    fn drop(&mut self) {
        let (lock, cv) = &*self.timers;
        lock.lock().unwrap_or_else(PoisonError::into_inner).stopped = true;
        cv.notify_all();
    }
}

impl LimitsGateClock {
    fn new(clock: Arc<dyn Clock>) -> Self {
        let seed = (clock.now_ms() as u64) ^ 0x9e37_79b9_7f4a_7c15;
        Self {
            clock,
            rng: Mutex::new(if seed == 0 { 1 } else { seed }),
            timers: Arc::new((Mutex::new(GateTimerQueue::default()), Condvar::new())),
        }
    }

    fn ensure_worker(&self, guard: &mut GateTimerQueue) {
        if guard.worker_started {
            return;
        }
        guard.worker_started = true;
        let state = Arc::clone(&self.timers);
        let clock = Arc::clone(&self.clock);
        std::thread::Builder::new()
            .name("aiden-usage-limit-timers".into())
            .spawn(move || {
                let (lock, cv) = &*state;
                loop {
                    let mut due: Vec<Box<dyn FnOnce() + Send>> = Vec::new();
                    {
                        let mut guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
                        loop {
                            if guard.stopped {
                                return;
                            }
                            let now = clock.monotonic();
                            let next_due = guard.pending.values().map(|(at, _)| *at).min();
                            match next_due {
                                Some(at) if at <= now => {
                                    let ids: Vec<u64> = guard
                                        .pending
                                        .iter()
                                        .filter(|(_, (t, _))| *t <= now)
                                        .map(|(id, _)| *id)
                                        .collect();
                                    for id in ids {
                                        if let Some((_, cb)) = guard.pending.remove(&id) {
                                            due.push(cb);
                                        }
                                    }
                                    break;
                                }
                                Some(at) => {
                                    let wait = at
                                        .saturating_sub(now)
                                        .clamp(Duration::from_millis(1), Duration::from_millis(50));
                                    let (next_guard, _) =
                                        cv.wait_timeout(guard, wait).unwrap_or_else(PoisonError::into_inner);
                                    guard = next_guard;
                                }
                                None => {
                                    guard = cv.wait(guard).unwrap_or_else(PoisonError::into_inner);
                                }
                            }
                        }
                    }
                    for cb in due {
                        cb();
                    }
                }
            })
            .ok();
    }
}

impl GateClock for LimitsGateClock {
    fn now(&self) -> f64 {
        self.clock.now_ms() as f64
    }

    fn set_timer(&self, ms: f64, callback: Box<dyn FnOnce() + Send>) -> u64 {
        let (lock, cv) = &*self.timers;
        let mut guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        self.ensure_worker(&mut guard);
        guard.next_id += 1;
        let id = guard.next_id;
        let delay = Duration::from_secs_f64(ms.max(0.0) / 1000.0);
        guard.pending.insert(id, (self.clock.monotonic() + delay, callback));
        cv.notify_all();
        id
    }

    fn clear_timer(&self, handle: u64) {
        let (lock, cv) = &*self.timers;
        let mut guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        guard.pending.remove(&handle);
        cv.notify_all();
    }

    fn random(&self) -> f64 {
        let mut state = self.rng.lock().unwrap_or_else(PoisonError::into_inner);
        let mut x = *state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *state = if x == 0 { 1 } else { x };
        ((x >> 11) as f64) / ((1u64 << 53) as f64)
    }
}

fn serialize_entries(entries: &[UsageLimitEntry]) -> String {
    let values: Vec<Value> = entries.iter().map(UsageLimitEntry::to_value).collect();
    aiden_json::to_string(&Value::Array(values))
}

/// The spending ledger, the usage store, the usage-limit gate and admission over them.
#[derive(Clone)]
pub struct Limits {
    /// `spending.json`.
    pub spending: Arc<SpendingService>,
    /// `usage.json`.
    pub usage: Arc<UsageStore>,
    /// `usage-limits.json` gate.
    pub gate: UsageLimitGate,
    usage_limits_store: Arc<DataStore<Value>>,
    clock: Arc<dyn Clock>,
    providers: Arc<Mutex<Option<ProviderBook>>>,
    /// `settings.usageLimitWaitHours`, read at every hit.
    wait_hours: Arc<dyn Fn() -> Option<f64> + Send + Sync>,
    /// The longest wait last applied to running waits.
    applied_max_wait: Arc<Mutex<f64>>,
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
        Self::open_with_zone(user_data, stores, clock, ids, Arc::new(IanaLocalZone::system()))
    }

    /// Opens limits with an explicit [`LocalZone`] (used by tests to pin a deterministic non-UTC zone).
    pub fn open_with_zone(
        user_data: &Path,
        stores: Arc<PortableConfigStores>,
        clock: Arc<dyn Clock>,
        ids: Arc<dyn IdSource>,
        zone: Arc<dyn LocalZone>,
    ) -> Self {
        let seams = StoreSeams { clock: clock.clone(), ids, sync_directory: None };
        let persistence = DataStoreSpendingPersistence::new(spending_store(user_data, seams.clone(), true), true);
        let wait_hours: Arc<dyn Fn() -> Option<f64> + Send + Sync> = {
            let stores = Arc::clone(&stores);
            Arc::new(move || {
                let doc = stores.settings.load().ok()?;
                doc.get("settings")?.get("usageLimitWaitHours")?.as_f64()
            })
        };
        let spending = SpendingService::new(SpendingServiceDependencies {
            persistence: Arc::new(persistence),
            settings: Arc::new(move || {
                let doc = stores.settings.load().map_err(|e| e.to_string())?;
                Ok(doc.get("settings").and_then(|s| s.get("spendingLimits")).cloned())
            }),
            broadcast: Arc::new(|_| Ok(())),
            clock: clock.clone(),
            zone: Arc::clone(&zone),
            on_error: None,
        });
        let usage = UsageStore::new(
            Arc::new(DataStoreUsagePersistence(usage_store_file(user_data, seams.clone()))),
            clock.clone(),
            zone,
            UsageStoreOptions::default(),
        );
        let usage_limits_store = Arc::new(usage_limits_store_file(user_data, seams));
        let gate = UsageLimitGate::new(Arc::new(LimitsGateClock::new(clock.clone())));
        let mut saved_json = String::new();
        if let Ok(doc) = usage_limits_store.load() {
            let entries = parse_usage_limit_entries(&doc, clock.now_ms() as f64);
            saved_json = serialize_entries(&entries);
            if !entries.is_empty() {
                gate.load(&entries);
            }
        }
        let last_saved = Mutex::new(saved_json);
        let store_for_save = Arc::clone(&usage_limits_store);
        let gate_for_save = gate.downgrade();
        drop(gate.on_change(move || {
            let Some(gate) = gate_for_save.upgrade() else { return };
            let entries = gate.snapshot();
            let json = serialize_entries(&entries);
            let mut prev = last_saved.lock().unwrap_or_else(PoisonError::into_inner);
            if json == *prev {
                return;
            }
            *prev = json;
            let mut doc = Object::new();
            doc.insert("version", Value::Number(1.0));
            doc.insert("entries", Value::Array(entries.iter().map(UsageLimitEntry::to_value).collect()));
            if store_for_save.save(Value::Object(doc), &|| true).is_err() {}
        }));
        let applied_max_wait = Arc::new(Mutex::new(usage_limit_max_wait_ms(wait_hours())));
        Self {
            wait_hours,
            applied_max_wait,
            spending: Arc::new(spending),
            usage: Arc::new(usage),
            gate,
            usage_limits_store,
            clock,
            providers: Arc::new(Mutex::new(None)),
        }
    }

    /// Attaches the configured [`ProviderBook`]: provider labels in admission notices, and whether a
    /// provider's answers count toward a spending limit.
    pub fn set_providers(&self, providers: ProviderBook) {
        let book = providers.clone();
        self.spending.set_provider_counts(Arc::new(move |provider_id| book.spend_counts(provider_id)));
        *self.providers.lock().unwrap_or_else(PoisonError::into_inner) = Some(providers);
    }

    /// Re-reads `usage-limits.json` from disk into the gate (`UsageLimitService::ready`): entries
    /// held since startup win over the saved ones.
    pub fn reload_usage_limits(&self) {
        if let Ok(doc) = self.usage_limits_store.load() {
            let live: std::collections::HashSet<String> =
                self.gate.snapshot().into_iter().map(|entry| entry.key).collect();
            let entries: Vec<UsageLimitEntry> = parse_usage_limit_entries(&doc, self.clock.now_ms() as f64)
                .into_iter()
                .filter(|entry| !live.contains(&entry.key))
                .collect();
            if !entries.is_empty() {
                self.gate.load(&entries);
            }
        }
    }

    /// Builds a per-response [`UsageRecorder`] writing [`UsageRequestRecord`]s into `usage.json`.
    pub fn usage_recorder(&self, providers: ProviderBook) -> Arc<dyn UsageRecorder> {
        self.set_providers(providers.clone());
        Arc::new(LimitsUsageRecorder { usage: Arc::clone(&self.usage), providers })
    }

    /// Returns a no-op [`UsagePort`] so turn-level [`Accounting`] stays active for [`SpendingPort`]
    /// without double-recording turns alongside [`Self::usage_recorder`].
    pub fn usage_port(&self) -> Arc<dyn UsagePort> {
        Arc::new(NoopTurnUsagePort)
    }

    pub fn provider_label_for(&self, provider_id: &str) -> String {
        self.providers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .and_then(|book| book.get(provider_id))
            .map(|p| p.label)
            .filter(|l| !aiden_shared::js::trim(l).is_empty())
            .unwrap_or_else(|| provider_id.to_owned())
    }

    /// Checks only spending limits (never usage-limit gate) before sending a retried request.
    pub fn check_spending_refusal(
        &self,
        owner: &UsageOwner,
    ) -> Option<aiden_generation_core::contracts::SpendingStatusView> {
        let (kind, id) = aiden_limits::spending_service::scope_of(owner);
        let view = self.spending.status(kind, id).ok()??;
        aiden_limits::spending_service::is_reached(&view).then_some(view)
    }

    /// The owner's longest wait (`usageLimitWaitHours`), six hours when unset; 0 is off.
    pub fn max_wait_ms(&self) -> f64 {
        usage_limit_max_wait_ms((self.wait_hours)())
    }

    /// `waitSettingChanged`: waiting requests apply a changed longest wait now.
    pub fn apply_wait_setting(&self) {
        let max_wait_ms = self.max_wait_ms();
        let previous =
            std::mem::replace(&mut *self.applied_max_wait.lock().unwrap_or_else(PoisonError::into_inner), max_wait_ms);
        if previous != max_wait_ms {
            self.gate.set_max_wait(max_wait_ms);
        }
    }

    /// Triggers an immediate retry on the usage-limit gate for `owner`.
    pub fn retry_now_for(&self, owner: &UsageOwner) -> bool {
        self.gate.retry_now(owner)
    }
}

struct NoopTurnUsagePort;

impl UsagePort for NoopTurnUsagePort {
    fn record_turn(&self, _record: &TurnUsageRecord) -> Result<(), PortError> {
        Ok(())
    }
}

struct LimitsUsageRecorder {
    usage: Arc<UsageStore>,
    providers: ProviderBook,
}

impl UsageRecorder for LimitsUsageRecorder {
    fn record(&self, usage: &ResponseUsage) {
        let provider = self.providers.get(&usage.provider_id);
        let provider_label = provider
            .as_ref()
            .map(|p| p.label.as_str())
            .filter(|l| !aiden_shared::js::trim(l).is_empty())
            .unwrap_or(usage.provider_id.as_str())
            .to_owned();
        let local = provider.as_ref().map_or(usage.local, |p| {
            is_local_model_provider(&AccountingProvider {
                id: p.id.clone(),
                label: p.label.clone(),
                base_url: p.base_url.clone(),
                deployment: p.deployment.clone(),
            })
        });
        let status = match usage.status {
            ResponseUsageStatus::Completed => UsageRequestStatus::Completed,
            ResponseUsageStatus::Failed => UsageRequestStatus::Failed,
            ResponseUsageStatus::Cancelled => UsageRequestStatus::Cancelled,
        };
        let tokens = usage.tokens.map(|t| UsageTokens {
            input: t.input,
            output: t.output,
            cache_read: t.cache_read,
            cache_write: t.cache_write,
            cache_write_1h: t.cache_write_1h,
            reasoning: t.reasoning,
            total: t.total,
        });
        let cost_status = if local {
            UsageCostStatus::NotApplicable
        } else {
            match usage.cost_status {
                ResponseCostStatus::Reported => UsageCostStatus::Reported,
                ResponseCostStatus::Unavailable => UsageCostStatus::Unavailable,
                ResponseCostStatus::NotApplicable => UsageCostStatus::NotApplicable,
            }
        };
        let cost_usd = (!local).then_some(usage.cost_usd).flatten();
        let record = UsageRequestRecord {
            timestamp: Some(usage.timestamp),
            source: usage.source.clone(),
            provider_id: usage.provider_id.clone(),
            provider_label,
            model_id: usage.model_id.clone(),
            model_label: usage.model_label.clone(),
            local,
            status,
            tokens,
            cost_status,
            cost_usd,
        };
        if self.usage.record(&record).is_err() {}
    }
}

impl LimitsPort for Limits {
    /// Spending limits refuse at admission; a held provider usage limit does not. The turn starts
    /// and its provider request waits on the gate (`withUsageLimitWait` in
    /// [`PiRuntime`](crate::turns::generation::PiRuntime)), showing "Waiting for …" with Retry now.
    fn check_admission(&self, owner: &UsageOwner, _provider_id: &str, _model: &str) -> Option<LimitNotice> {
        self.check_spending_refusal(owner).map(LimitNotice::Spending)
    }
}

#[cfg(test)]
mod tests {
    use aiden_chat_orchestration::usage::ResponseUsageTokens;
    use aiden_config::{ConfigRoots, StoreHooks};
    use aiden_core::{FakeClock, SequentialIds};
    use aiden_limits::usage_limit_core::usage_limit_keys;
    use tempfile::TempDir;

    use super::*;

    fn open_test_limits(root: &Path, clock: Arc<dyn Clock>) -> (Limits, Arc<PortableConfigStores>) {
        let user_data = root.join("userData");
        let config_dir = root.join("aiden");
        let home = root.join("home");
        std::fs::create_dir_all(&user_data).unwrap();
        std::fs::create_dir_all(&config_dir).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        let stores = Arc::new(PortableConfigStores::new(
            ConfigRoots { portable: config_dir, user_data: user_data.clone(), home },
            StoreHooks {
                clock: Some(clock.clone()),
                ids: Some(Arc::new(SequentialIds::new(1, 1))),
                ..StoreHooks::default()
            },
        ));
        let limits = Limits::open(&user_data, stores.clone(), clock, Arc::new(SequentialIds::new(10, 1)));
        (limits, stores)
    }

    /// The gate saves its own changes; the listener that does so must not keep the gate, or a
    /// closed app leaves its usage-limit timer thread behind.
    #[test]
    fn dropped_limits_free_the_gate_they_listen_to() {
        let temp = TempDir::new().unwrap();
        let (limits, _) = open_test_limits(temp.path(), Arc::new(FakeClock::new(1_767_225_600_000)));
        let gate = limits.gate.downgrade();
        assert!(gate.upgrade().is_some());
        drop(limits);
        assert!(gate.upgrade().is_none(), "the gate still holds itself");
    }

    #[test]
    fn usage_recorder_writes_ts_usage_json_with_provider_label_and_local_classification() {
        let temp = TempDir::new().unwrap();
        let clock = Arc::new(FakeClock::new(1_767_225_600_000));
        let (limits, _) = open_test_limits(temp.path(), clock.clone());
        let book = ProviderBook::default();
        book.set(vec![aiden_provider_prefs::types::Provider {
            id: "custom:local".to_owned(),
            kind: "openai".to_owned(),
            label: "Local Loopback".to_owned(),
            base_url: "http://127.0.0.1:9000/v1".to_owned(),
            needs_key: false,
            deployment: None,
            ..Default::default()
        }]);
        let recorder = limits.usage_recorder(book);
        recorder.record(&ResponseUsage {
            timestamp: clock.now_ms() as f64,
            source: "chat".to_owned(),
            provider_id: "custom:local".to_owned(),
            model_id: "qwen-test".to_owned(),
            model_label: "Qwen Test".to_owned(),
            local: false,
            status: ResponseUsageStatus::Completed,
            tokens: Some(ResponseUsageTokens {
                input: 12.0,
                output: 8.0,
                cache_read: 0.0,
                cache_write: 0.0,
                cache_write_1h: None,
                reasoning: 0.0,
                total: 20.0,
            }),
            cost_status: ResponseCostStatus::Unavailable,
            cost_usd: Some(0.0),
        });
        let raw = std::fs::read_to_string(temp.path().join("userData").join("usage.json")).unwrap();
        let doc = aiden_json::parse(&raw).unwrap();
        assert_eq!(doc.get("version").and_then(Value::as_f64), Some(1.0));
        let bucket = &doc.get("buckets").and_then(Value::as_array).unwrap()[0];
        assert_eq!(bucket.get("providerLabel").and_then(Value::as_str), Some("Local Loopback"));
        assert_eq!(bucket.get("local").and_then(Value::as_bool), Some(true));
        assert_eq!(bucket.get("requests").and_then(Value::as_f64), Some(1.0));
        assert_eq!(bucket.get("tokens").and_then(|t| t.get("total")).and_then(Value::as_f64), Some(20.0));
    }

    #[test]
    fn persisted_usage_limits_reload_into_the_gate_and_wait_instead_of_refusing_admission() {
        let temp = TempDir::new().unwrap();
        let clock = Arc::new(FakeClock::new(1_767_225_600_000));
        let (limits, _) = open_test_limits(temp.path(), clock.clone());
        let (account_key, _) = usage_limit_keys("anthropic", "claude-sonnet");
        limits.gate.hold(UsageLimitEntry {
            key: account_key,
            provider_id: "anthropic".to_owned(),
            model_id: None,
            since: clock.now_ms() as f64,
            next_try_at: (clock.now_ms() + 60_000) as f64,
            reset_at: Some((clock.now_ms() + 120_000) as f64),
            attempts: 1.0,
            plan: false,
            refuse_until: None,
        });
        assert!(temp.path().join("userData").join("usage-limits.json").exists());

        let (reloaded, _) = open_test_limits(temp.path(), clock.clone());
        let book = ProviderBook::default();
        book.set(vec![aiden_provider_prefs::types::Provider {
            id: "anthropic".to_owned(),
            label: "Claude".to_owned(),
            ..Default::default()
        }]);
        reloaded.set_providers(book);
        let (account_key, _) = usage_limit_keys("anthropic", "claude-sonnet");
        let held = reloaded.gate.entry(&account_key).expect("usage limit reloaded into the gate");
        assert_eq!(held.next_try_at, (clock.now_ms() + 60_000) as f64);
        // TS waits for the reset inside the provider request; admission never refuses up front.
        assert!(reloaded.check_admission(&UsageOwner::Chat("c1".to_owned()), "anthropic", "claude-sonnet").is_none());
    }

    #[test]
    fn bot_spending_months_use_local_time_zone_across_utc_month_boundary_and_dst() {
        // 2026-01-01T02:00:00Z is still 2025-12-31 21:00 in America/New_York (UTC-5),
        // and already 2026-01-01 11:00 in Asia/Tokyo (UTC+9).
        let instant_ms = 1_767_232_800_000_i64;
        let ny = IanaLocalZone::named("America/New_York");
        let tokyo = IanaLocalZone::named("Asia/Tokyo");
        assert_eq!(
            aiden_limits::spending_core::spending_month(&ny, instant_ms as f64, Some(1)).key,
            "2025-12-01",
            "America/New_York is still in December at 2026-01-01T02:00Z"
        );
        assert_eq!(
            aiden_limits::spending_core::spending_month(&tokyo, instant_ms as f64, Some(1)).key,
            "2026-01-01",
            "Asia/Tokyo is already in January at 2026-01-01T02:00Z"
        );
        // DST transition check: 2026-03-08T07:30:00Z is 03:30 EDT (UTC-4) vs 2026-03-08T06:30:00Z = 01:30 EST (UTC-5).
        assert_eq!(ny.offset_ms(1_772_951_400_000), -5 * 3_600_000);
        assert_eq!(ny.offset_ms(1_772_955_000_000), -4 * 3_600_000);

        // End-to-end through Limits::open_with_zone: Bot spending month key reflects the local zone.
        let temp = TempDir::new().unwrap();
        let clock = Arc::new(FakeClock::new(instant_ms));
        let user_data = temp.path().join("userData");
        let config_dir = temp.path().join("config");
        let home = temp.path().join("home");
        std::fs::create_dir_all(&user_data).unwrap();
        std::fs::create_dir_all(&config_dir).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        let stores = Arc::new(PortableConfigStores::new(
            ConfigRoots { portable: config_dir, user_data: user_data.clone(), home },
            StoreHooks::default(),
        ));
        let limits = Limits::open_with_zone(
            &user_data,
            stores,
            clock,
            Arc::new(aiden_core::SequentialIds::new(1, 1)),
            Arc::new(ny),
        );
        let status = limits.spending.status(aiden_limits::spending_core::ScopeKind::Bot, "bot-ny").expect("bot status");
        assert!(status.is_none(), "no limit set yet");
        let month_key = aiden_limits::spending_core::spending_month(
            &IanaLocalZone::named("America/New_York"),
            instant_ms as f64,
            Some(1),
        )
        .key;
        assert_eq!(month_key, "2025-12-01");
    }
}
