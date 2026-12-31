//! Computer Use: turning it on and checking again, while the helper has not answered.

use std::sync::Arc;

use aiden_computer_use::contract::CuaDriverError;
use aiden_computer_use::driver::{CuaDriverHostFactory, CuaDriverHostLike};
use aiden_computer_use::fake_driver::FakeCuaDriver;
use aiden_e2e::{AppHarness, Options};
use tokio_util::sync::CancellationToken;

use super::Held;

struct SlowHelper {
    inner: Arc<dyn CuaDriverHostFactory>,
    held: Arc<Held>,
}

#[async_trait::async_trait]
impl CuaDriverHostFactory for SlowHelper {
    async fn create_host(&self, cancel: CancellationToken) -> Result<Arc<dyn CuaDriverHostLike>, CuaDriverError> {
        self.held.answer_later().await;
        self.inner.create_host(cancel).await
    }
}

#[test]
fn the_window_goes_on_while_the_computer_use_helper_answers() {
    let mut app = AppHarness::launch(Options::default().with_platform(aiden_core::Platform::MacOs));
    app.finish_lm_studio_onboarding();
    let held = Arc::new(Held::default());
    let helper = SlowHelper { inner: FakeCuaDriver::default_macos_desktop().factory(), held: Arc::clone(&held) };
    app.state().services.computer_use.set_driver_factory_for_tests(Some(Arc::new(helper)));
    crate::open_settings_section(&mut app, aiden_settings_core::SettingsSection::ComputerUse);

    app.wait_until("the page", |a| a.role("switch", "Enable Computer Use beta").is_some());
    app.click_role("switch", "Enable Computer Use beta");
    app.wait_until("the question", |a| a.button("Enable Computer Use").is_some());
    held.hold();
    held.window_goes_on(&mut app, "turning Computer Use on", |app| {
        app.click_button("Enable Computer Use");
        app.pump();
    });
    app.wait_until("the helper to be asked", |_| held.asked());
    assert!(app.is_disabled("button", "Enable Computer Use"), "the question waits for its answer");
    held.let_go();
    app.wait_until("Computer Use to be ready", |a| {
        a.has_text_containing("Ready") && !a.is_disabled("switch", "Enable Computer Use beta")
    });
}
