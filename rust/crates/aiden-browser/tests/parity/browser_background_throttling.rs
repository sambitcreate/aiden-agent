//! port-of: main/services/browser/background-throttling.test.ts

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_browser::background_throttling::{
    BackgroundThrottlingTarget, BrowserBackgroundThrottling, ThrottlingAbortSignal,
};

#[derive(Clone)]
struct Guest {
    destroyed: Arc<AtomicBool>,
    enabled: Arc<AtomicBool>,
    writes: Arc<Mutex<Vec<bool>>>,
}

impl BackgroundThrottlingTarget for Guest {
    fn is_destroyed(&self) -> bool {
        self.destroyed.load(Ordering::SeqCst)
    }
    fn set_background_throttling(&self, value: bool) {
        assert!(!self.destroyed.load(Ordering::SeqCst), "never touch a destroyed native guest");
        self.enabled.store(value, Ordering::SeqCst);
        self.writes.lock().unwrap().push(value);
    }
}

struct Fixture {
    policy: BrowserBackgroundThrottling<Guest>,
    guest: Guest,
}

impl Fixture {
    fn enabled(&self) -> bool {
        self.guest.enabled.load(Ordering::SeqCst)
    }
    fn writes(&self) -> Vec<bool> {
        self.guest.writes.lock().unwrap().clone()
    }
    fn destroy(&self) {
        self.guest.destroyed.store(true, Ordering::SeqCst);
    }
}

fn fixture() -> Fixture {
    let guest = Guest {
        destroyed: Arc::new(AtomicBool::new(false)),
        enabled: Arc::new(AtomicBool::new(true)),
        writes: Arc::default(),
    };
    Fixture { policy: BrowserBackgroundThrottling::new(guest.clone()), guest }
}

/// ts: overlapping capture and automation preserve scheduling until the last owner finishes
#[test]
fn overlapping_capture_and_automation_preserve_scheduling_until_the_last_owner_finishes() {
    let f = fixture();
    let capture = f.policy.acquire(None);
    let automation = f.policy.acquire(None);
    capture();
    assert!(!f.enabled());
    capture();
    assert!(!f.enabled(), "duplicate release cannot consume another owner");
    automation();
    assert!(f.enabled());
    assert_eq!(f.writes(), vec![false, true]);
}

/// ts: cancellation restores idle scheduling even before a native operation settles
#[test]
fn cancellation_restores_idle_scheduling_even_before_a_native_operation_settles() {
    let f = fixture();
    let abort = ThrottlingAbortSignal::new();
    let release = f.policy.acquire(Some(&abort));
    abort.abort();
    assert!(f.enabled());
    release();
    f.policy.acquire(Some(&abort))();
    assert_eq!(f.writes(), vec![false, true]);
}

/// ts: crash reset retires old ownership without releasing a replacement operation
#[test]
fn crash_reset_retires_old_ownership_without_releasing_a_replacement_operation() {
    let f = fixture();
    let stale = f.policy.acquire(None);
    f.policy.reset();
    assert!(f.enabled());
    let replacement = f.policy.acquire(None);
    stale();
    assert!(!f.enabled());
    replacement();
    assert!(f.enabled());
}

/// ts: destroyed guests can release all owners without native calls
#[test]
fn destroyed_guests_can_release_all_owners_without_native_calls() {
    let f = fixture();
    let release = f.policy.acquire(None);
    f.destroy();
    f.policy.reset();
    release();
    f.policy.acquire(None)();
    assert_eq!(f.writes(), vec![false]);
}
