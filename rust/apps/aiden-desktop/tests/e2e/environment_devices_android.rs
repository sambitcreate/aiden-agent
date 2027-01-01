//! port-of: tests/e2e/environment-devices-android.spec.ts

use aiden_core::Platform;
use aiden_desktop::environment_ui::launcher::LAUNCHER_MORE_KEY;
use aiden_e2e::{AppHarness, Options};
use aiden_feature_devices::ViewerStreamStatus;
use aiden_shell::top_bar::ENVIRONMENT_TOGGLE_KEY;

use crate::environment_devices_support::{
    FakeDeviceBackend, TestPortsGuard, button_description, click_in_view, fill_in_view, is_pressed, pointer_click,
    pointer_drag,
};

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
    app.wait_until("launcher", |a| a.h.by_key(LAUNCHER_MORE_KEY).is_some());
    app.click_key(LAUNCHER_MORE_KEY);
    app.click_key("env-launch-devices");
    click_in_view(&mut app, "devices-enable-consent");
    app.wait_until("the Android picker", |a| a.has_text_containing("Pixel_Fold_API_34"));
    (app, guard, backend)
}

fn is_live(app: &AppHarness) -> bool {
    let ui = &app.h.state().devices.ui;
    ui.frame.is_some() && ui.stream_status == ViewerStreamStatus::Live && ui.input_connected
}

/// The serve-emu gestures the hub received, in order, without the decoder's own `reset-video`.
fn gestures(backend: &FakeDeviceBackend) -> Vec<String> {
    let inputs = backend.hub_inputs().into_iter().filter(|i| i.tag == 0x01 && i.body["type"] != "reset-video");
    inputs
        .map(|i| match i.body["type"].as_str() {
            Some("touch") => format!("touch:{}", i.body["action"].as_str().unwrap_or_default()),
            _ => i.body.to_string(),
        })
        .collect()
}

/// rust-only (`device-viewer-3d.tsx`, `interactionRef.current?.end()` on unmount): the 3D view goes
/// away under a finger, so the finger is lifted on the device.
#[test]
#[cfg_attr(not(target_os = "macos"), ignore = "the TypeScript spec is macOS-only: the H.264 decoder is the Mac's own")]
fn leaving_the_3d_view_during_a_touch_lifts_the_finger() {
    let (mut app, _guard, backend) = setup(android_backend());
    app.click_role("button", "Open Pixel_Fold_API_34");
    app.wait_until("the 3D view", |a| a.h.state().devices.ui.frame_3d_ready && a.h.state().devices.ui.input_connected);
    let placed = std::cell::Cell::new(None);
    app.wait_until("the 3D view to settle", |a| {
        let now = a.h.by_key("devices-viewer-screen").map(|node| node.info.rect);
        now.is_some() && now == placed.replace(now)
    });
    let (x, y) = app.h.by_key("devices-viewer-screen").expect("the 3D view").center();
    app.h.rt.pointer_move(x, y);
    app.h.rt.pointer_down(x, y);
    app.wait_until("the touch", |_| gestures(&backend) == ["touch:down"]);
    app.h.update(|s, _| s.devices.ui.viewer_mode = aiden_feature_devices::ViewerMode::Flat2D);
    app.wait_until("the flat view", |a| !a.h.state().devices.ui.frame_3d_ready);
    app.wait_until("the finger to lift", |_| gestures(&backend) == ["touch:down", "touch:up"]);
}

/// ts: lists, streams, drives, folds, and configures an emulator on a Mac without Xcode
#[test]
#[cfg_attr(not(target_os = "macos"), ignore = "the TypeScript spec is macOS-only: the H.264 decoder is the Mac's own")]
fn lists_streams_drives_folds_and_configures_an_emulator_on_a_mac_without_xcode() {
    let (mut app, _guard, backend) = setup(android_backend());
    assert!(app.has_text_containing("Xcode is not installed."));
    assert!(app.has_text_containing("Pixel_8_API_34"));

    app.click_role("button", "Open Pixel_Fold_API_34");
    app.wait_until("the live H.264 stream", is_live);
    assert!(backend.hub_requests().iter().any(|r| r.path == "/vendor/serve-emu/ws"));
    assert_eq!(app.h.state().devices.ui.frame_size, Some((128, 256)), "the decoded keyframe's own size");
    for name in ["Back", "Home", "Recents", "Power"] {
        assert!(app.button(name).is_some() && !app.is_disabled("button", name), "{name}");
    }

    // A stream the Mac decodes shows in 3D. Touches on the drawn screen, keys, and hardware
    // buttons travel as serve-emu JSON gestures.
    app.wait_until("the 3D view", |a| a.h.state().devices.ui.frame_3d_ready && a.h.state().devices.ui.input_connected);
    assert!(is_pressed(&app, "3D view"));
    // As Playwright does, tap only once the view has stopped moving.
    let placed = std::cell::Cell::new(None);
    app.wait_until("the 3D view to settle", |a| {
        let now = a.h.by_key("devices-viewer-screen").map(|node| node.info.rect);
        now.is_some() && now == placed.replace(now)
    });
    pointer_click(&mut app, "devices-viewer-screen");
    app.type_text("a");
    app.press("Enter");
    app.press("Escape");
    app.click_button("Recents");
    let expected = [
        "touch:down",
        "touch:up",
        r#"{"type":"text","text":"a"}"#,
        r#"{"type":"key","keycode":66}"#,
        r#"{"type":"back"}"#,
        r#"{"type":"recents"}"#,
    ];
    app.wait_until("the gestures", |_| gestures(&backend).last().is_some_and(|sent| sent == expected[5]));
    assert_eq!(gestures(&backend), expected);

    // Dragging around the drawn device turns it and never touches it.
    let [x, y, w, h] = app.h.by_key("devices-viewer-screen").expect("the 3D view").info.rect;
    let drawn = |app: &mut AppHarness| {
        let mut picture = None;
        app.h.update(|s, _| picture = s.devices.framed_picture());
        picture.expect("a picture of the framed device")
    };
    let facing = drawn(&mut app);
    assert!(drawn(&mut app) == facing, "a resting device draws the same");
    let (grabbed, dropped) = ((x + 4.0, y + 4.0), (x + 4.0 + w * 0.4, y + 4.0 + h * 0.1));
    app.h.rt.pointer_move(grabbed.0, grabbed.1);
    app.h.rt.pointer_down(grabbed.0, grabbed.1);
    app.pump();
    app.h.rt.pointer_move(dropped.0, dropped.1);
    app.pump();
    // Letting go springs it to the nearest resting view, so look while it is held.
    assert!(drawn(&mut app) != facing, "the device turned");
    app.h.rt.pointer_up(dropped.0, dropped.1);
    app.pump();
    assert_eq!(gestures(&backend).len(), expected.len());
    app.click_button("Restore 3D view");

    // In the flat view Option-drag sends two fingers as two pointer ids.
    app.click_button("Flat view");
    app.wait_until("the flat view", |a| is_pressed(a, "Flat view") && is_live(a));
    let [x, y, w, h] = app.h.by_key("devices-viewer-screen").expect("the flat view").info.rect;
    app.h.rt.physical_input(rune::PhysicalInput::Modifiers(rune::Mods { alt: true, ..Default::default() }));
    app.pump();
    pointer_drag(&mut app, (x + w * 0.7, y + h * 0.5), (x + w * 0.6, y + h * 0.5), 1);
    app.h.rt.physical_input(rune::PhysicalInput::Modifiers(rune::Mods::default()));
    app.pump();
    app.wait_until("both fingers to lift", |_| {
        [0, 1]
            .iter()
            .all(|id| backend.hub_inputs().iter().any(|i| i.body["pointerId"] == *id && i.body["action"] == "up"))
    });

    // The foldable reports a hinge, so the view offers Fold and Unfold.
    app.wait_until("the open posture", |a| is_pressed(a, "Unfold device"));
    app.click_button("Fold device");
    app.wait_until("the folded posture", |a| is_pressed(a, "Fold device"));
    let folds: Vec<String> = backend
        .hub_calls()
        .into_iter()
        .filter(|(method, url, _)| method == "POST" && url.contains("/vendor/serve-emu/api/fold"))
        .map(|(_, _, body)| body)
        .collect();
    assert!(matches!(&folds[..], [body] if body.contains("closed")), "{folds:?}");
    // The encoder restarts at the outer display's size; the stream recovers.
    app.wait_until("the outer display", |a| is_live(a) && a.h.state().devices.ui.frame_size == Some((256, 128)));
    let [_, _, w, h] = app.h.by_key("devices-viewer-screen").expect("the flat view").info.rect;
    assert!((w / h - 2.0).abs() < 0.05, "the outer display is {w}x{h}");

    // The drawer offers the emulator's own settings, run as adb argv.
    click_in_view(&mut app, "viewer-tools-toggle");
    app.wait_until("the frontmost app", |a| a.has_text_containing("com.example.shop"));
    assert!(app.role("heading", "Emulator").is_some());
    assert!(!app.has_text("Push notification"));
    let network = app.role("switch", "Network (Wi-Fi and data)").expect("the network switch").key().to_string();
    click_in_view(&mut app, &network);
    app.wait_until("the network to turn off", |_| {
        let adb: Vec<String> =
            backend.commands().into_iter().filter(|(cmd, _)| cmd == "adb").map(|(_, args)| args.join(" ")).collect();
        ["wifi", "data"].iter().all(|radio| adb.contains(&format!("-s emulator-5554 shell svc {radio} disable")))
    });
    click_in_view(&mut app, "close-device-tools");

    click_in_view(&mut app, "viewer-screenshot");
    app.wait_until("the screenshot chip", |a| a.starting_with("button", "Remove Pixel_Fold_API_34").is_some());
    assert!(backend.hub_calls().iter().any(|(_, url, _)| url.contains("/vendor/serve-emu/api/screenshot")));

    // The grant never reaches the hub, and serve-emu sees the hub's own origin.
    for request in backend.hub_requests() {
        assert!(!request.query.contains("t=") && !request.query.contains("host="), "leaked grant: {}", request.query);
        assert_eq!(request.cookie, None);
        assert!(request.origin.is_none_or(|origin| origin.starts_with("http://127.0.0.1:")));
    }

    // Floated over the chat, the emulator still streams through serve-emu and takes Android input.
    let before = gestures(&backend).len();
    app.click_button("Float over chat");
    app.wait_until("the live mini-player", |a| a.h.by_key("mini-frame").is_some() && is_live(a));
    for key in ["mini-back", "mini-home", "mini-recents"] {
        assert!(app.h.by_key(key).is_some(), "{key}");
    }
    assert!(app.button("Rotate").is_none());
    app.wait_for_toasts_to_clear();
    pointer_click(&mut app, "mini-screen");
    app.type_text("b");
    app.click_key("mini-back");
    let expected = ["touch:down", "touch:up", r#"{"type":"text","text":"b"}"#, r#"{"type":"back"}"#];
    app.wait_until("the floating gestures", |_| gestures(&backend).len() >= before + expected.len());
    assert_eq!(gestures(&backend)[before..], expected);
    assert!(!backend.hub_requests().iter().any(|r| r.path.contains("/serve-sim/")));
    app.click_button("Dock device in its tab");
    app.wait_until("the docked live screen", |a| {
        a.h.by_key("device-mini-player").is_none() && a.h.by_key("devices-viewer-screen").is_some() && is_live(a)
    });

    app.click_button("Close emulator");
    app.wait_until("the picker", |a| a.button("Open Pixel_Fold_API_34").is_some());
}

/// ts: saves a screenshot, overlays element frames, follows logcat, pastes, and erases an emulator
#[test]
#[cfg_attr(not(target_os = "macos"), ignore = "the TypeScript spec is macOS-only: the H.264 decoder is the Mac's own")]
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

    // The overlay draws serve-emu's uiautomator nodes, skipping the full-screen root.
    click_in_view(&mut app, "feat-ax-overlay");
    app.wait_until("the AX counts", |a| a.has_text("2 elements"));
    let rect = app.h.state().devices.ui.screen_rect.expect("screen rect");
    app.h.rt.pointer_move(rect[0] + rect[2] * 0.5, rect[1] + rect[3] * (1575.0 / 2160.0));
    app.pump();
    app.wait_until("the hovered element", |a| {
        let hover = a.h.state().devices.ui.ax_hover.as_ref();
        hover.is_some_and(|(label, role)| label == "Add to cart" && role == "Button")
    });
    click_in_view(&mut app, "feat-ax-overlay");
    app.wait_until("the overlay to close", |a| a.h.by_key("device-ax-label").is_none());

    // Logcat streams only while the section is open, and can follow the frontmost app.
    let opens = || {
        let all = backend.hub_requests().into_iter().filter(|r| r.path.contains("/vendor/serve-emu/api/logcat"));
        all.map(|r| r.query).collect::<Vec<_>>()
    };
    assert_eq!(opens(), Vec::<String>::new());
    // A hub that refuses the first connection is asked again.
    backend.refuse_logs(1);
    click_in_view(&mut app, "feat-log");
    app.wait_until("the logcat lines", |a| a.has_text_containing("Cart failed to load"));
    assert_eq!(opens().len(), 2);
    assert!(app.has_text_containing("START u0"));
    assert!(app.role("log", "Emulator logcat").is_some());
    fill_in_view(&mut app, "log-filter", "error");
    app.wait_until("the filtered log", |a| {
        a.has_text_containing("Cart failed to load") && !a.has_text_containing("START u0")
    });
    app.wait_until("the app filter", |a| a.role("switch", "Only the frontmost app").is_some());
    let follow = app.role("switch", "Only the frontmost app").expect("the app filter").key().to_string();
    click_in_view(&mut app, &follow);
    app.wait_until("the app's own log", |_| opens().len() == 3);
    assert!(opens()[0].contains("device=emulator-5554") && !opens()[0].contains("package="), "{:?}", opens());
    assert!(opens()[2].contains("device=emulator-5554&package=com.example.shop"), "{:?}", opens());
    click_in_view(&mut app, "feat-log");
    app.wait_until("the log feed to close", |a| a.h.state().devices.ui.log.feed.is_none());

    // Pasting types this Mac's clipboard into the emulator through its hub.
    let clipboard = rune::clipboard::memory();
    clipboard.set_text("hello from host");
    app.h.rt.use_clipboard(&clipboard);
    click_in_view(&mut app, "feat-paste");
    app.wait_until("the paste", |a| a.h.state().devices.pasted_texts.contains(&"hello from host".to_string()));
    assert!(backend.hub_calls().iter().any(|(method, url, body)| {
        method == "POST" && url.contains("/vendor/serve-emu/api/text") && body.contains("hello from host")
    }));

    assert!(app.is_disabled("button", "Copy from device"));
    assert_eq!(
        button_description(&app, "Copy from device").as_deref(),
        Some("Android Emulators do not let adb read their clipboard.")
    );

    // Erase asks first, then shuts down through the hub and wipes the AVD.
    click_in_view(&mut app, "feat-erase");
    app.wait_until("the warning", |a| a.has_text_containing("The emulator shuts down first"));
    app.wait_until("the erase confirmation", |a| a.h.by_key("device-erase-confirm").is_some());
    click_in_view(&mut app, "device-erase-confirm");
    app.wait_until("the erase", |a| a.h.state().devices.erased_devices == vec!["Pixel_Fold_API_34".to_string()]);
    assert!(backend.hub_calls().iter().any(|(_, url, _)| url.ends_with("/api/devices/shutdown")));
    assert!(
        backend.commands().iter().any(|(cmd, args)| { cmd == "emulator" && args.iter().any(|a| a == "-wipe-data") })
    );
}
