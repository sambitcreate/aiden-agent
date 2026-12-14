//! Rust-only e2e (no TS spec twin; `computerUse:status` is an async IPC call and the renderer
//! shows "Checking…" until it answers).
//!
//! The first Computer Use status read after launch must not run the driver probe while the
//! window builds its view: Settings shows "Checking…" while a slow driver answers, then its
//! answer. A fake driver behind a gate stands in for a slow helper; no real Computer Use helper,
//! TCC prompt, screen or network is touched.

use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use aiden_computer_use::contract::CuaDriverError;
use aiden_computer_use::driver::{CuaDriverHostFactory, CuaDriverHostLike};
use aiden_computer_use::fake_driver::FakeCuaDriver;
use aiden_e2e::{AppHarness, Options};
use tokio_util::sync::CancellationToken;

/// The fake driver's factory, holding every host creation until [`GatedFactory::release`] (5 s at most).
struct GatedFactory {
    inner: Arc<dyn CuaDriverHostFactory>,
    open: Mutex<bool>,
    wake: Condvar,
}

impl GatedFactory {
    fn release(&self) {
        *self.open.lock().expect("gate") = true;
        self.wake.notify_all();
    }
}

#[async_trait::async_trait]
impl CuaDriverHostFactory for GatedFactory {
    async fn create_host(&self, cancel: CancellationToken) -> Result<Arc<dyn CuaDriverHostLike>, CuaDriverError> {
        {
            let open = self.open.lock().expect("gate");
            drop(self.wake.wait_timeout_while(open, Duration::from_secs(5), |open| !*open).expect("gate"));
        }
        self.inner.create_host(cancel).await
    }
}

#[cfg(target_os = "macos")]
#[test]
fn the_first_computer_use_status_read_shows_checking_while_the_driver_answers() {
    let mut app = AppHarness::launch(Options::default().with_platform(aiden_core::Platform::MacOs));
    app.finish_lm_studio_onboarding();
    let driver = FakeCuaDriver::default_macos_desktop();
    let computer_use = Arc::clone(&app.state().services.computer_use);
    computer_use.set_driver_factory_for_tests(Some(driver.factory()));
    assert!(computer_use.set_enabled(true).expect("enable computer use").ready, "the fake driver is ready");

    // A slow driver, and nothing cached: the next read is the first one.
    let gated = Arc::new(GatedFactory { inner: driver.factory(), open: Mutex::new(false), wake: Condvar::new() });
    computer_use.set_driver_factory_for_tests(Some(Arc::clone(&gated) as Arc<dyn CuaDriverHostFactory>));

    app.click_button("Settings");
    app.wait_until("Settings navigation", |a| a.role("navigation", "Settings").is_some());
    let nav_label = if app.button("Computers & VMs").is_some() { "Computers & VMs" } else { "Computer Use" };
    if app.button(nav_label).is_some_and(|n| !app.hittable(&n)) {
        app.h.wheel(aiden_feature_settings::shell::SIDEBAR_SCROLL_KEY, -400.0);
        app.pump();
        app.h.settle();
    }
    app.click_button(nav_label);
    app.wait_until("the Computer Use page says Checking… while the driver answers", |a| {
        a.has_text_containing("Checking…")
    });
    assert!(
        matches!(
            computer_use.readiness_state(),
            aiden_feature_approvals::computer_use_access::ComputerUseReadinessState::Checking
        ),
        "the approval card reads Checking too"
    );

    gated.release();
    app.wait_until("the driver's answer replaces Checking…", |a| {
        a.has_text_containing("Ready") && !a.has_text_containing("Checking…")
    });
    assert!(computer_use.status_snapshot().is_some_and(|s| s.is_ok_and(|s| s.ready)));
}
