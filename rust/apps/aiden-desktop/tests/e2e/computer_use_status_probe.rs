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

    crate::open_settings_section(&mut app, aiden_settings_core::SettingsSection::ComputerUse);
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

/// `Tooltip` (`ui-primitives.tsx`): an icon button says what it does in Aiden's own hint, after
/// 300 ms under the pointer and at once when the keyboard reaches it.
#[cfg(target_os = "macos")]
#[test]
fn an_icon_buttons_hint_shows_after_a_moment_and_at_once_for_the_keyboard() {
    use aiden_feature_settings::computer_use::REFRESH_KEY;
    let mut app = AppHarness::launch(Options::default().with_platform(aiden_core::Platform::MacOs));
    app.finish_lm_studio_onboarding();
    let computer_use = Arc::clone(&app.state().services.computer_use);
    computer_use.set_driver_factory_for_tests(Some(FakeCuaDriver::default_macos_desktop().factory()));
    assert!(computer_use.set_enabled(true).expect("enable computer use").ready, "the fake driver is ready");
    crate::open_settings_section(&mut app, aiden_settings_core::SettingsSection::ComputerUse);
    app.wait_until("the button", |a| a.h.by_key(REFRESH_KEY).is_some() && a.has_text_containing("Ready"));
    app.h.settle();

    let hint = |a: &AppHarness| a.h.rt.help_tooltip().map(|(text, bounds)| (text.to_owned(), bounds));
    assert!(app.h.hover(REFRESH_KEY));
    app.h.rt.frame(0.2);
    assert_eq!(hint(&app), None, "not yet");
    app.h.rt.frame(0.15);
    let (text, bounds) = hint(&app).expect("the hint under the pointer");
    assert_eq!(text, "Check again");
    let button = app.h.by_key(REFRESH_KEY).expect("the button").info.rect;
    assert!((button[1] - (bounds[1] + bounds[3]) - 6.0).abs() < 1.0, "6 px over it: {bounds:?} {button:?}");

    app.h.hover_at(1.0, 1.0);
    app.h.rt.frame(1.0);
    assert_eq!(hint(&app), None, "it leaves with the pointer");
    for _ in 0..120 {
        if app.h.focused().as_deref() == Some(REFRESH_KEY) {
            break;
        }
        app.press("Tab");
    }
    assert_eq!(app.h.focused().as_deref(), Some(REFRESH_KEY), "Tab reaches the button");
    assert_eq!(hint(&app).map(|(text, _)| text).as_deref(), Some("Check again"), "without a wait");
}
