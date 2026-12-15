//! port-of: tests/e2e/environment-devices-android.spec.ts

use aiden_core::Platform;
use aiden_devices::client::FoldPosture;
use aiden_e2e::{AppHarness, Options};
use aiden_shell::top_bar::ENVIRONMENT_TOGGLE_KEY;

use crate::environment_devices_support::{FakeDeviceBackend, TestPortsGuard, click_in_view};

fn android_backend() -> FakeDeviceBackend {
    FakeDeviceBackend::new()
        .with_ios_unavailable("Xcode is not installed.")
        .with_android_available()
        .with_android_device("emulator-5554", "Pixel_Fold_API_34", true)
        .with_avd("Pixel_Fold_API_34\nPixel_8_API_34\n")
}

fn setup(backend: FakeDeviceBackend) -> (AppHarness, TestPortsGuard, FakeDeviceBackend) {
    let guard = TestPortsGuard::install(backend.clone());
    let mut app = AppHarness::launch(
        Options::default().with_platform(Platform::MacOs).with_env("AIDEN_EXPERIMENTAL_DEVICES", "1"),
    );
    app.finish_lm_studio_onboarding();
    app.click_key(ENVIRONMENT_TOGGLE_KEY);
    app.wait_until("launcher", |a| a.h.by_key("env-launch-devices").is_some());
    app.click_key("env-launch-devices");
    click_in_view(&mut app, "devices-enable-consent");
    app.wait_until("the Android picker", |a| a.has_text_containing("Pixel_Fold_API_34"));
    (app, guard, backend)
}

/// ts: lists, streams, drives, folds, and configures an emulator on a Mac without Xcode
#[test]
fn lists_streams_drives_folds_and_configures_an_emulator_on_a_mac_without_xcode() {
    let (mut app, _guard, backend) = setup(android_backend());
    assert!(app.has_text_containing("Xcode is not installed."));
    assert!(app.has_text_containing("Pixel_8_API_34"));

    app.click_role("button", "Open Pixel_Fold_API_34");
    app.wait_until("the Android viewer", |a| a.h.by_key("viewer-rail-back").is_some());
    assert!(app.h.by_key("viewer-rail-recents").is_some());
    assert!(app.h.by_key("viewer-rail-android-rotate").is_some());

    // Back goes through the real input port.
    click_in_view(&mut app, "viewer-rail-back");
    app.wait_until("the back key", |a| a.h.state().devices.sent_inputs.iter().any(|i| i == "back"));
    assert!(backend.inputs().iter().any(|i| i == "back"));

    // Fold posture goes through the hub's fold route.
    click_in_view(&mut app, "viewer-tools-toggle");
    app.wait_until("the tools drawer", |a| a.h.by_key("device-tools-drawer").is_some());
    app.wait_until("the fold controls", |a| a.h.by_key("android-fold-closed").is_some());
    click_in_view(&mut app, "android-fold-closed");
    app.wait_until("the folded posture", |a| {
        a.h.state().devices.ui.android_fold.fold.as_ref().and_then(|f| f.posture) == Some(FoldPosture::Closed)
    });
    assert!(backend.hub_calls().iter().any(|(method, url, body)| {
        method == "POST" && url.contains("/vendor/serve-emu/api/fold") && body.contains("closed")
    }));
    click_in_view(&mut app, "android-fold-opened");
    app.wait_until("the unfolded posture", |a| {
        a.h.state().devices.ui.android_fold.fold.as_ref().and_then(|f| f.posture) == Some(FoldPosture::Opened)
    });
}

/// ts: saves a screenshot, overlays element frames, follows logcat, pastes, and erases an emulator
#[test]
fn saves_a_screenshot_overlays_element_frames_follows_logcat_pastes_and_erases_an_emulator() {
    let (mut app, _guard, backend) = setup(android_backend());
    app.click_role("button", "Open Pixel_Fold_API_34");
    app.wait_until("the Android viewer", |a| a.h.by_key("devices-viewer-screen").is_some());
    click_in_view(&mut app, "viewer-tools-toggle");
    app.wait_until("the tools drawer", |a| a.h.by_key("device-tools-drawer").is_some());

    // Screenshot through the emulator hub route, saved where the dialog says.
    click_in_view(&mut app, "viewer-screenshot-options");
    app.wait_until("the screenshot options", |a| a.role("menuitem", "Save screenshot…").is_some());
    app.click_role("menuitem", "Save screenshot…");
    let saved = app.h.state().paths.user_data.join("emulator.png");
    app.answer_file_dialog(Some(saved.clone()));
    app.wait_until("the saved screenshot", |a| a.state().live_toasts().iter().any(|t| t == "Saved emulator.png."));
    assert_eq!(std::fs::read(&saved).unwrap(), *backend.state.png.lock().unwrap());
    assert!(backend.hub_calls().iter().any(|(method, url, _)| {
        method == "GET" && url.contains("/vendor/serve-emu/api/screenshot?device=emulator-5554")
    }));

    // AX overlay reads uiautomator nodes.
    click_in_view(&mut app, "feat-ax-overlay");
    app.wait_until("the AX overlay", |a| !a.h.state().devices.ax_elements.is_empty());
    assert!(app.h.state().devices.ax_elements.iter().any(|n| n.label == "Search"));

    // Logcat follows the hub's emulator log endpoint.
    assert!(!backend.hub_requests().iter().any(|r| r.path.contains("/vendor/serve-emu/api/logcat")));
    click_in_view(&mut app, "feat-log");
    app.wait_until("the logcat lines", |a| {
        a.h.state().devices.event_log.iter().any(|l| l.contains("ActivityManager") || l.contains("Shop"))
    });
    assert!(backend.hub_requests().iter().any(|r| r.path.contains("/vendor/serve-emu/api/logcat")));

    // Pasting types this Mac's clipboard into the emulator through its hub.
    let clipboard = rune::clipboard::memory();
    clipboard.set_text("hello from host");
    app.h.rt.use_clipboard(&clipboard);
    click_in_view(&mut app, "feat-paste");
    app.wait_until("the paste", |a| a.h.state().devices.pasted_texts.contains(&"hello from host".to_string()));
    assert!(backend.hub_calls().iter().any(|(method, url, body)| {
        method == "POST" && url.contains("/vendor/serve-emu/api/text") && body.contains("hello from host")
    }));

    // Erase asks first, then shuts down through the hub and wipes the AVD.
    click_in_view(&mut app, "feat-erase");
    app.wait_until("the erase confirmation", |a| a.h.by_key("device-erase-confirm").is_some());
    click_in_view(&mut app, "device-erase-confirm");
    app.wait_until("the erase", |a| a.h.state().devices.erased_devices == vec!["Pixel_Fold_API_34".to_string()]);
    assert!(backend.hub_calls().iter().any(|(_, url, _)| url.ends_with("/api/devices/shutdown")));
    assert!(
        backend.commands().iter().any(|(cmd, args)| { cmd == "emulator" && args.iter().any(|a| a == "-wipe-data") })
    );
}
