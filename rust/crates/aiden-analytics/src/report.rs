//! port-of: main/services/analytics/analytics-feature-reports.test.ts
//!
//! The host-neutral reporting seam (`main/services/analytics/analytics-report.ts`): shared
//! services report here; each host registers its own sender.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use aiden_json::Object;

/// A host's sender: an event name and the properties it would carry.
pub type Reporter = Arc<dyn Fn(&str, Option<&Object>) + Send + Sync>;
/// Captures the consent an action began under, for a report that runs after the action.
pub type ActionReporterFactory = Arc<dyn Fn() -> Reporter + Send + Sync>;

struct Seam {
    reporter: Option<Reporter>,
    action: Option<ActionReporterFactory>,
    generation: u64,
}

static SEAM: LazyLock<Mutex<Seam>> = LazyLock::new(|| Mutex::new(Seam { reporter: None, action: None, generation: 0 }));
static GENERATION: AtomicU64 = AtomicU64::new(0);
/// Reports on their way, so a test can wait for a delayed metadata lookup to land.
static IN_FLIGHT: LazyLock<(Mutex<usize>, std::sync::Condvar)> =
    LazyLock::new(|| (Mutex::new(0), std::sync::Condvar::new()));

/// A guard for one report running on a worker thread.
pub struct InFlight(());

impl Drop for InFlight {
    fn drop(&mut self) {
        let (lock, ready) = &*IN_FLIGHT;
        let mut count = match lock.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        *count = count.saturating_sub(1);
        ready.notify_all();
    }
}

/// Mark a report as in flight (`reportChatMessageSent`'s metadata lookup).
pub fn in_flight() -> InFlight {
    let (lock, _) = &*IN_FLIGHT;
    let mut count = match lock.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    *count += 1;
    InFlight(())
}

/// `analyticsSettled`: wait until every report that started has landed.
pub fn settled() {
    let (lock, ready) = &*IN_FLIGHT;
    let mut count = match lock.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    while *count > 0 {
        count = match ready.wait(count) {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
    }
}

/// `setAnalyticsReporter`.
pub fn set_analytics_reporter(next: Option<Reporter>, capture_action: Option<ActionReporterFactory>) {
    let mut seam = match SEAM.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    seam.reporter = next;
    seam.action = if seam.reporter.is_some() { capture_action } else { None };
    seam.generation += 1;
    GENERATION.store(seam.generation, Ordering::SeqCst);
}

/// `captureAnalyticsReporter`: captures the sender and the action's consent before any metadata
/// lookup, so a later consent change or a replacement sender cannot authorize the earlier action.
pub fn capture_analytics_reporter() -> Reporter {
    let (current, captured, generation) = {
        let seam = match SEAM.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        let Some(current) = seam.reporter.clone() else {
            return Arc::new(|_, _| {});
        };
        let captured = seam.action.as_ref().map(|action| action()).unwrap_or_else(|| Arc::clone(&current));
        (current, captured, seam.generation)
    };
    Arc::new(move |event, props| {
        let unchanged = GENERATION.load(Ordering::SeqCst) == generation
            && match SEAM.lock() {
                Ok(seam) => seam.reporter.as_ref().is_some_and(|now| Arc::ptr_eq(now, &current)),
                Err(poisoned) => {
                    let seam = poisoned.into_inner();
                    seam.reporter.as_ref().is_some_and(|now| Arc::ptr_eq(now, &current))
                }
            };
        if !unchanged {
            return;
        }
        let call = std::panic::AssertUnwindSafe(|| captured(event, props));
        let _ignored = std::panic::catch_unwind(call);
    })
}

/// `reportAnalyticsEvent`.
pub fn report_analytics_event(event: &str, props: Option<&Object>) {
    let reporter = match SEAM.lock() {
        Ok(seam) => seam.reporter.clone(),
        Err(poisoned) => poisoned.into_inner().reporter.clone(),
    };
    let Some(reporter) = reporter else { return };
    let call = std::panic::AssertUnwindSafe(|| reporter(event, props));
    let _ignored = std::panic::catch_unwind(call);
}
