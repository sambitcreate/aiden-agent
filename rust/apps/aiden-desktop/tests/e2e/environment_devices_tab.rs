//! port-of: tests/e2e/environment-devices-tab.spec.ts

use aiden_core::Platform;
use aiden_desktop::environment_ui::launcher::LAUNCHER_MORE_KEY;
use aiden_desktop::environment_ui::{EnvironmentTab, TAB_DEVICES_KEY};
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options};
use aiden_shell::top_bar::ENVIRONMENT_TOGGLE_KEY;

use crate::environment_devices_support::{FakeDeviceBackend, IOS_NAME, TestPortsGuard, click_in_view};

fn launch(platform: Platform, flag: &str) -> AppHarness {
    let mut app =
        AppHarness::launch(Options::default().with_platform(platform).with_env("AIDEN_EXPERIMENTAL_DEVICES", flag));
    app.finish_lm_studio_onboarding();
    app
}

fn open_environment(app: &mut AppHarness) {
    app.click_key(ENVIRONMENT_TOGGLE_KEY);
    app.wait_until("the environment panel", |a| a.h.by_key("environment-new-tab-panel").is_some());
}

/// ts: stays unavailable off macOS even when the flag is set
#[test]
fn stays_unavailable_off_macos_even_when_the_flag_is_set() {
    let _guard = TestPortsGuard::install(FakeDeviceBackend::new());
    let mut app = launch(Platform::Linux, "1");
    assert!(!app.h.state().devices.devices_enabled());
    open_environment(&mut app);
    app.click_key(LAUNCHER_MORE_KEY);
    assert!(app.h.by_key("env-launch-devices").is_none());
    assert!(app.h.by_key("environment-devices-panel").is_none());
    // Even a deep link to the devices tab cannot open it.
    app.h.update(|s, tx| s.open_environment_tab(EnvironmentTab::Devices, tx));
    app.pump();
    assert!(app.h.by_key("environment-devices-panel").is_none());
}

/// ts: opens from the launcher, supports keyboard tab navigation, and respects the kill switch
#[test]
fn opens_from_the_launcher_supports_keyboard_tab_navigation_and_respects_the_kill_switch() {
    let backend = FakeDeviceBackend::new();
    let _guard = TestPortsGuard::install(backend.clone());
    let mut app = AppHarness::launch(
        Options::default()
            .with_platform(Platform::MacOs)
            .with_workspace("Aiden E2E workspace")
            .with_env("AIDEN_EXPERIMENTAL_DEVICES", "1"),
    );
    app.finish_lm_studio_onboarding();
    assert!(app.h.state().devices.devices_enabled());

    // A committed saved chat reopens its Environment tabs after a relaunch.
    app.send("Remember the Device tool in this saved chat.");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);

    open_environment(&mut app);
    app.wait_until("Device launcher", |a| a.h.by_key(LAUNCHER_MORE_KEY).is_some());
    app.click_key(LAUNCHER_MORE_KEY);
    app.click_key("env-launch-devices");
    app.wait_until("the Devices tab panel", |a| a.h.by_key(TAB_DEVICES_KEY).is_some());
    assert_eq!(app.h.state().environment_ui.active_tab, EnvironmentTab::Devices);
    assert!(app.h.by_key("environment-devices-panel").is_some());
    // The consent view offers explicit setup and explains the npm helpers before anything runs.
    app.wait_until("the setup action", |a| a.role("button", "Set up simulator streaming").is_some());
    assert!(!app.h.state().devices.ui.compact);
    assert!(!app.is_disabled("button", "Set up simulator streaming"));
    assert!(app.has_text_containing("node-datachannel"));
    assert_eq!(backend.calls().iter().filter(|c| c.starts_with("ensureReady")).count(), 0);

    // At both a wide and a narrow window: New workspace tab focuses New tab, ArrowLeft lands on
    // Device and its panel stays visible.
    for (width, height) in [(900.0, 800.0), (560.0, 800.0)] {
        app.resize((width, height));
        app.click_key("env-new-tab-btn");
        app.wait_until("New tab launcher", |a| a.h.by_key("environment-tab-new").is_some());
        app.pump();
        app.h.update(|_, tx| tx.focus("environment-tab-new", true));
        app.pump();
        assert!(app.h.by_key("environment-tab-new").is_some_and(|n| n.info.focused));
        app.press("ArrowLeft");
        app.wait_until("Device tab selected by keyboard", |a| {
            a.h.state().environment_ui.active_tab == EnvironmentTab::Devices
        });
        assert!(app.h.by_key(TAB_DEVICES_KEY).is_some_and(|n| n.info.focused), "Device tab focused");
        assert!(app.h.by_key("environment-devices-panel").is_some());
        assert!(app.role("button", "Set up simulator streaming").is_some());
        assert!(app.has_text_containing("node-datachannel"));
    }
    app.resize((1280.0, 800.0));

    // Explicit setup starts the hub through the real service.
    click_in_view(&mut app, "devices-enable-consent");
    app.wait_until("simulator listed", |a| a.has_text_containing(IOS_NAME));
    assert!(backend.calls().iter().any(|c| c.starts_with("ensureReady")));
    assert!(aiden_devices::device_service::read_device_consent(&app.h.state().devices.ssh_store_dir).streaming);

    // Relaunching restores the saved chat with the Device tab selected and visible.
    let mut app = app.relaunch();
    app.wait_until("the restored Device tab", |a| {
        a.h.state().environment_ui.active_tab == EnvironmentTab::Devices
            && a.h.by_key("environment-devices-panel").is_some()
    });
    assert!(app.h.by_key(TAB_DEVICES_KEY).is_some());

    // The kill switch hides the launcher and the panel on the next launch.
    drop(app);
    let mut killed = launch(Platform::MacOs, "0");
    assert!(!killed.h.state().devices.devices_enabled());
    open_environment(&mut killed);
    killed.click_key(LAUNCHER_MORE_KEY);
    assert!(killed.h.by_key("env-launch-devices").is_none());
    killed.h.update(|s, tx| s.open_environment_tab(EnvironmentTab::Devices, tx));
    killed.pump();
    assert!(killed.h.by_key("environment-devices-panel").is_none());
    assert_eq!(killed.h.state().environment_ui.active_tab, EnvironmentTab::NewTab);
}
