//! Remote Access: the page's own refresh, its buttons and turning it off, while Tailscale's
//! command line has not answered.

use std::sync::Arc;

use aiden_e2e::{AppHarness, Options};
use aiden_feature_settings::remote_access::RemoteConnectionMode;
use aiden_remote_host::util::BoxFut;
use aiden_remote_server::tailscale::TailscaleCommandRunner;

use super::{Held, timed};

struct Tailscale(Arc<Held>);

impl TailscaleCommandRunner for Tailscale {
    fn run(&self, _args: &[&str]) -> BoxFut<'_, Result<String, String>> {
        Box::pin(async {
            self.0.answer_later().await;
            Err("Tailscale is stopped.".to_owned())
        })
    }
}

/// The Remote Access page of a computer that serves the local network and Tailscale.
fn open_page() -> (AppHarness, Arc<Held>) {
    let mut app = AppHarness::launch(Options::default().with_env("AIDEN_REMOTE_LOOPBACK_ONLY", "1"));
    app.finish_lm_studio_onboarding();
    let held = Arc::new(Held::default());
    let remote = &app.state().services.remote;
    remote.set_tailscale_for_tests(Arc::new(Tailscale(Arc::clone(&held))));
    let runtime = &app.state().services.background.as_ref().expect("the app started").runtime;
    remote.set_enabled(runtime, true).expect("Remote Access turns on");
    remote.set_connection_mode(runtime, RemoteConnectionMode::Both).expect("both connections");
    crate::open_settings_section(&mut app, aiden_settings_core::SettingsSection::RemoteAccess);
    app.wait_until("the page", |a| a.role("switch", "Enable Aiden Remote Access").is_some());
    (app, held)
}

#[test]
fn the_remote_access_page_refreshes_while_the_window_goes_on() {
    let _ports = aiden_e2e::hold_remote_port_range();
    let (mut app, held) = open_page();
    timed(&mut app, "Remote Access page refresh, Tailscale answers at once", |app| app.advance_clock(11_000));
    held.hold();
    held.window_goes_on(&mut app, "Remote Access page refresh", |app| {
        app.advance_clock(11_000);
        app.pump();
    });
    app.wait_until("the refresh to ask Tailscale", |_| held.asked());
    held.window_goes_on(&mut app, "another click during the refresh", |app| app.click_button("Models & Providers"));
    held.let_go();
}

#[test]
fn turning_remote_access_off_is_drawn_while_tailscale_is_asked() {
    let _ports = aiden_e2e::hold_remote_port_range();
    let (mut app, held) = open_page();
    held.hold();
    held.window_goes_on(&mut app, "turning Remote Access off", |app| {
        app.click_role("switch", "Enable Aiden Remote Access");
        app.pump();
    });
    app.wait_until("Tailscale to be asked", |_| held.asked());
    assert!(app.is_disabled("switch", "Enable Aiden Remote Access"), "the switch waits for its answer");
    held.let_go();
    app.wait_until("Remote Access to be off", |a| {
        !a.is_disabled("switch", "Enable Aiden Remote Access") && !a.state().services.remote.keeps_application_alive()
    });
}
