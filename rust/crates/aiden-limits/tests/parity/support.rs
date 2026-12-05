//! Shared helpers for the ported tests.

use std::sync::Arc;

use aiden_limits::zone::days_from_civil;

/// `Date.UTC(year, month0, day, hour, minute)`.
pub fn utc(year: i64, month0: i64, day: i64, hour: i64, minute: i64) -> f64 {
    let y = year + month0.div_euclid(12);
    let m = month0.rem_euclid(12) + 1;
    ((days_from_civil(y, m, 1) + day - 1) * 86_400_000 + hour * 3_600_000 + minute * 60_000) as f64
}

/// `Math.round(x * 100) / 100`.
pub fn cents(x: f64) -> f64 {
    aiden_json::js_round(x * 100.0) / 100.0
}

/// UTC as a shared zone.
pub fn utc_zone() -> Arc<dyn aiden_limits::zone::LocalZone> {
    Arc::new(aiden_limits::zone::UTC)
}

/// Parse JSON text.
pub fn json(text: &str) -> aiden_json::Value {
    aiden_json::parse(text).unwrap()
}

use std::sync::Mutex;

use aiden_json::Value;
use aiden_limits::spending_core::SpendingDocument;
use aiden_limits::spending_service::{
    SpendingChangedEvent, SpendingPersistence, SpendingService, SpendingServiceDependencies,
};
use aiden_testkit::FakeClock;

/// The TS test's in-memory persistence: `load` returns a fixed value, `save` appends.
pub struct MemoryPersistence {
    /// What `load` returns.
    pub load: Option<Value>,
    /// Every saved document.
    pub saved: Arc<Mutex<Vec<SpendingDocument>>>,
}

impl SpendingPersistence for MemoryPersistence {
    fn load(&self) -> Result<Option<Value>, String> {
        Ok(self.load.clone())
    }

    fn save(&self, document: &SpendingDocument) -> Result<(), String> {
        self.saved.lock().unwrap().push(document.clone());
        Ok(())
    }
}

/// `service(settings, saved, events, load)`.
pub fn memory_service(
    settings: Option<Value>,
    saved: Arc<Mutex<Vec<SpendingDocument>>>,
    events: Arc<Mutex<Vec<SpendingChangedEvent>>>,
    load: Option<Value>,
    now: i64,
) -> SpendingService {
    SpendingService::new(SpendingServiceDependencies {
        persistence: Arc::new(MemoryPersistence { load, saved }),
        settings: Arc::new(move || Ok(settings.clone())),
        broadcast: Arc::new(move |e| {
            events.lock().unwrap().push(e.clone());
            Ok(())
        }),
        clock: Arc::new(FakeClock::new(now)),
        zone: utc_zone(),
        on_error: None,
    })
}
