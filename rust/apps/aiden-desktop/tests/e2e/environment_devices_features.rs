//! port-of: tests/e2e/environment-devices-features.spec.ts

use aiden_core::Platform;
use aiden_desktop::environment_ui::launcher::LAUNCHER_MORE_KEY;
use aiden_e2e::{AppHarness, Options};
use aiden_shell::top_bar::ENVIRONMENT_TOGGLE_KEY;

use crate::environment_devices_support::{
    FakeDeviceBackend, IOS_NAME, IOS_UDID, TestPortsGuard, click_in_view, fill_in_view,
};

/// ts: saves a screenshot, overlays element frames, pinches, shows the event log, and erases after confirming
#[test]
fn saves_a_screenshot_overlays_element_frames_pinches_shows_event_log_and_erases_after_confirming() {
    let backend = FakeDeviceBackend::new();
    let _guard = TestPortsGuard::install(backend.clone());
    let mut app = AppHarness::launch(
        Options::default().with_platform(Platform::MacOs).with_env("AIDEN_EXPERIMENTAL_DEVICES", "1"),
    );
    app.finish_lm_studio_onboarding();
    app.click_key(ENVIRONMENT_TOGGLE_KEY);
    app.wait_until("launcher", |a| a.h.by_key(LAUNCHER_MORE_KEY).is_some());
    app.click_key(LAUNCHER_MORE_KEY);
    app.click_key("env-launch-devices");
    click_in_view(&mut app, "devices-enable-consent");
    app.wait_until("the simulator row", |a| a.role("button", &format!("Open {IOS_NAME}")).is_some());
    app.click_role("button", &format!("Open {IOS_NAME}"));
    app.wait_until("the viewer", |a| a.h.by_key("devices-viewer-screen").is_some());
    // The live screen reports Live before the power features are exercised.
    app.wait_until("the live screen", |a| {
        a.h.state().devices.ui.frame.is_some()
            && a.h.state().devices.ui.stream_status == aiden_feature_devices::ViewerStreamStatus::Live
    });

    // Save screenshot… goes through the save dialog; cancelling writes nothing.
    click_in_view(&mut app, "viewer-screenshot-options");
    app.wait_until("the screenshot options", |a| a.role("menuitem", "Save screenshot…").is_some());
    // The framed capture is offered only while the 3D view shows; this stream is flat.
    assert!(app.role("menuitem", "Save framed screenshot…").is_none());
    app.click_role("menuitem", "Save screenshot…");
    app.answer_file_dialog(None);
    let saved = app.h.state().paths.user_data.join("phone.png");
    assert!(!saved.exists());
    click_in_view(&mut app, "viewer-screenshot-options");
    app.wait_until("the screenshot options", |a| a.role("menuitem", "Save screenshot…").is_some());
    app.click_role("menuitem", "Save screenshot…");
    app.answer_file_dialog(Some(saved.clone()));
    app.wait_until("the saved screenshot", |a| a.state().live_toasts().iter().any(|t| t == "Saved phone.png."));
    assert_eq!(std::fs::read(&saved).unwrap(), *backend.state.png.lock().unwrap());
    assert!(backend.hub_calls().iter().any(|(_, url, _)| url.ends_with("/vendor/serve-sim/api/screenshot")));

    // Option-drag sends two mirrored touches in one multi-touch packet.
    // Touches made before the input socket connects are dropped, so wait for it.
    app.wait_until("the input socket", |a| a.h.state().devices.ui.input_connected);
    let node = app.h.by_key("devices-viewer-screen").expect("viewer screen");
    let [sx, sy, sw, sh] = node.info.rect;
    let start = (sx + sw * 0.7, sy + sh * 0.5);
    let end = (sx + sw * 0.6, sy + sh * 0.5);
    app.h.rt.physical_input(rune::PhysicalInput::Modifiers(rune::Mods { alt: true, ..Default::default() }));
    app.pump();
    app.h.rt.pointer_move(start.0, start.1);
    app.h.rt.pointer_down(start.0, start.1);
    app.pump();
    assert_eq!(app.h.state().devices.ui.touch_dots.len(), 2, "two touch indicators while Option is held");
    app.h.rt.pointer_move(end.0, end.1);
    app.pump();
    app.h.rt.pointer_up(end.0, end.1);
    app.pump();
    app.h.rt.physical_input(rune::PhysicalInput::Modifiers(rune::Mods::default()));
    app.pump();
    app.wait_until("the multi-touch packet", |_| {
        let inputs = backend.hub_inputs();
        ["begin", "move", "end"]
            .iter()
            .all(|kind| inputs.iter().any(|i| i.tag == 0x05 && i.body["type"].as_str() == Some(*kind)))
    });
    let begin =
        backend.hub_inputs().into_iter().find(|i| i.tag == 0x05 && i.body["type"] == "begin").expect("begin packet");
    let sum = begin.body["x1"].as_f64().unwrap_or(0.0) + begin.body["x2"].as_f64().unwrap_or(0.0);
    assert!((sum - 1.0).abs() < 0.02, "mirrored touches sum to 1: {sum} ({:?})", begin.body);

    // A trackpad pinch over the flat screen sends two fingers, and lifting off ends the touch.
    let pinches = |kind: &str| backend.hub_inputs().iter().filter(|i| i.tag == 0x05 && i.body["type"] == kind).count();
    let before = (pinches("begin"), pinches("end"));
    let at = (sx + sw * 0.5, sy + sh * 0.5);
    app.h.rt.magnify_event(rune::MagnifyEvent::new(0.0).at(at.0, at.1).phase(rune::GesturePhase::Began));
    app.h.rt.magnify_event(rune::MagnifyEvent::new(0.2).at(at.0, at.1).phase(rune::GesturePhase::Moved));
    app.pump();
    app.wait_until("the pinch to begin", |_| pinches("begin") == before.0 + 1);
    assert_eq!(pinches("end"), before.1, "both fingers stay down until the gesture ends");
    app.h.rt.magnify_event(rune::MagnifyEvent::new(0.0).at(at.0, at.1).phase(rune::GesturePhase::Ended));
    app.pump();
    app.wait_until("the pinch to end", |_| pinches("end") == before.1 + 1);

    // Recording control is mounted on the viewer rail for local devices.
    assert!(app.h.by_key("viewer-record").is_some(), "recording UI button is present");

    // Open the tools drawer: the feature sections live there.
    click_in_view(&mut app, "viewer-tools-toggle");
    app.wait_until("the tools drawer", |a| a.h.by_key("device-tools-drawer").is_some());

    // The accessibility overlay draws frames on the flat screen and names the hovered element.
    click_in_view(&mut app, "feat-ax-overlay");
    app.wait_until("the AX overlay", |a| a.h.state().devices.ax_elements.len() == 2);
    app.wait_until("the AX counts", |a| a.has_text("2 elements"));
    assert!(app.h.by_key("device-ax-frame-general").is_some());
    assert!(app.h.by_key("device-ax-frame-wifi").is_some());
    assert!(
        backend
            .hub_calls()
            .iter()
            .any(|(_, url, _)| { url.contains(&format!("/vendor/serve-sim/helper/{IOS_UDID}/ax")) })
    );
    let rect = app.h.state().devices.ui.screen_rect.expect("screen rect");
    app.h.rt.pointer_move(rect[0] + rect[2] * 0.5, rect[1] + rect[3] * 0.275);
    app.pump();
    app.wait_until("the hovered element", |a| {
        a.h.state().devices.ui.ax_hover.as_ref().is_some_and(|(label, role)| label == "General" && role == "Button")
    });
    assert!(app.h.by_key("device-ax-label").is_some());
    click_in_view(&mut app, "feat-ax-overlay");
    app.wait_until("the overlay to close", |a| {
        !a.h.state().devices.ui.ax_overlay_enabled && a.h.by_key("device-ax-frame-general").is_none()
    });
    assert!(app.h.by_key("device-ax-frame-wifi").is_none());

    // The event log subscribes only once it is opened, shows the events and filters them.
    let event_log_path = "/vendor/serve-sim/api/event-log/events";
    assert!(!backend.hub_requests().iter().any(|request| request.path.contains(event_log_path)));
    click_in_view(&mut app, "feat-log");
    app.wait_until("the event log", |a| !a.h.state().devices.event_log.is_empty());
    assert!(backend.hub_requests().iter().any(|request| request.path.contains(event_log_path)));
    app.wait_until("the event log entries", |a| {
        a.has_text_containing("Button home") && a.has_text_containing("Touch begin 0.50,0.50")
    });
    assert!(app.role("log", "Simulator events").is_some());
    fill_in_view(&mut app, "log-filter", "home");
    app.wait_until("the filtered log", |a| {
        a.has_text_containing("Button home") && !a.has_text_containing("Touch begin 0.50,0.50")
    });

    // visibilitychange closes the open SSE feed while hidden and resubscribes when visible again.
    let sse_before_hide = backend.hub_requests().iter().filter(|r| r.path.contains(event_log_path)).count();
    // `run` passes the window's own visibility here (`App::on_visibility`), which a mounted test
    // window has no handler for.
    app.h.update(|s, _| s.devices.set_document_visible(false));
    app.pump();
    assert!(app.h.state().devices.ui.log.feed.is_none(), "hidden document closes event-log SSE");
    app.h.update(|s, _| s.devices.set_document_visible(true));
    app.pump();
    app.wait_until("visibilitychange resubscribes SSE", |_| {
        backend.hub_requests().iter().filter(|r| r.path.contains(event_log_path)).count() > sse_before_hide
    });

    // The rail's Home presses the simulator's own button over the live socket; Paste and Copy use the clipboard.
    let home = |i: &crate::environment_devices_support::FakeHubInput| i.tag == 0x04 && i.body["button"] == "home";
    assert!(!backend.hub_inputs().iter().any(home));
    click_in_view(&mut app, "viewer-rail-home");
    app.wait_until("the home button", |_| backend.hub_inputs().iter().any(home));
    let clipboard = rune::clipboard::memory();
    clipboard.set_text("hello from host");
    app.h.rt.use_clipboard(&clipboard);
    click_in_view(&mut app, "feat-paste");
    app.wait_until("the paste", |a| a.h.state().devices.pasted_texts.contains(&"hello from host".to_string()));
    assert!(backend.commands().iter().any(|(cmd, args)| cmd == "xcrun" && args.iter().any(|a| a == "pbcopy")));
    assert_eq!(*backend.state.pasteboard.lock().unwrap(), "hello from host");
    *backend.state.pasteboard.lock().unwrap() = "from the simulator".to_string();
    click_in_view(&mut app, "feat-copy");
    app.wait_until("the copy toast", |a| {
        a.state().live_toasts().iter().any(|t| t == "Copied 18 bytes from the simulator.")
    });
    assert_eq!(clipboard.text().map(|t| t.to_string()).as_deref(), Some("from the simulator"));

    // Erase asks first; cancelling runs nothing, confirming shuts down then erases through simctl
    // and offers Boot to bring the simulator back.
    click_in_view(&mut app, "feat-erase");
    app.wait_until("the erase confirmation", |a| a.role("alertdialog", &format!("Erase {IOS_NAME}?")).is_some());
    assert!(app.has_text_containing("All content and settings"));
    click_in_view(&mut app, "device-erase-cancel");
    app.wait_until("the confirmation to close", |a| a.h.by_key("device-erase").is_none());
    assert!(app.h.state().devices.erased_devices.is_empty());
    assert!(!backend.commands().iter().any(|(cmd, args)| cmd == "xcrun" && args.iter().any(|a| a == "erase")));
    click_in_view(&mut app, "feat-erase");
    app.wait_until("the erase confirmation", |a| a.h.by_key("device-erase-confirm").is_some());
    click_in_view(&mut app, "device-erase-confirm");
    app.wait_until("the erase", |a| a.h.state().devices.erased_devices == vec![IOS_UDID.to_string()]);
    let verbs: Vec<Vec<String>> = backend
        .commands()
        .into_iter()
        .filter(|(cmd, args)| cmd == "xcrun" && args.first().map(String::as_str) == Some("simctl"))
        .map(|(_, args)| args)
        .collect();
    let shutdown = verbs.iter().position(|args| args.get(1).map(String::as_str) == Some("shutdown"));
    let erase = verbs.iter().position(|args| args.get(1).map(String::as_str) == Some("erase"));
    assert!(shutdown.is_some() && erase.is_some() && shutdown < erase, "simctl order: {verbs:?}");
    app.wait_until("the erased offer", |a| a.role("dialog", &format!("{IOS_NAME} was erased")).is_some());
    assert!(app.has_text_containing("It is shut down."));
    click_in_view(&mut app, "device-erase-offer-confirm");
    app.wait_until("the offer to close", |a| a.h.by_key("device-erase-offer").is_none());
    app.wait_until("the viewer to come back live", |a| {
        a.h.state().devices.ui.frame.is_some()
            && a.h.state().devices.ui.stream_status == aiden_feature_devices::ViewerStreamStatus::Live
    });
}

/// rust-only: the confirmation is a real modal over the whole window, and a slow erase keeps the
/// window working while the dialog says it is busy.
#[test]
fn a_slow_erase_keeps_the_window_working_behind_a_busy_dialog() {
    let backend = FakeDeviceBackend::new();
    let _guard = TestPortsGuard::install(backend.clone());
    let mut app = AppHarness::launch(
        Options::default().with_platform(Platform::MacOs).with_env("AIDEN_EXPERIMENTAL_DEVICES", "1"),
    );
    app.finish_lm_studio_onboarding();
    app.click_key(ENVIRONMENT_TOGGLE_KEY);
    app.wait_until("launcher", |a| a.h.by_key(LAUNCHER_MORE_KEY).is_some());
    app.click_key(LAUNCHER_MORE_KEY);
    app.click_key("env-launch-devices");
    click_in_view(&mut app, "devices-enable-consent");
    app.wait_until("the simulator row", |a| a.role("button", &format!("Open {IOS_NAME}")).is_some());
    app.click_role("button", &format!("Open {IOS_NAME}"));
    app.wait_until("the viewer", |a| a.h.by_key("devices-viewer-screen").is_some());
    click_in_view(&mut app, "viewer-tools-toggle");
    app.wait_until("the tools drawer", |a| a.h.by_key("device-tools-drawer").is_some());

    // Element frames are read again on their own, with nothing else waking the window.
    let reads = || backend.hub_calls().iter().filter(|(_, url, _)| url.ends_with("/ax")).count();
    click_in_view(&mut app, "feat-ax-overlay");
    app.wait_until("the first read", |_| reads() == 1);
    app.wait_until("the first frames", |a| !a.h.state().devices.ax_elements.is_empty());
    app.advance_clock(2_100);
    app.wait_until("the second read", |_| reads() >= 2);
    click_in_view(&mut app, "feat-ax-overlay");

    // The dialog sits in the middle of the window, blocks what is behind it, and Escape cancels.
    click_in_view(&mut app, "feat-erase");
    app.wait_until("the erase confirmation", |a| a.h.by_key("device-erase-confirm").is_some());
    let (width, _) = app.h.state().viewport();
    let [x, _, w, _] = app.h.by_key("device-erase").expect("the dialog").info.rect;
    assert!((x + w / 2.0 - width / 2.0).abs() < 1.0, "centred in the window: {x} + {w} of {width}");
    let behind = app.h.by_key(ENVIRONMENT_TOGGLE_KEY);
    assert!(behind.is_none_or(|node| !app.hittable(&node)), "the page behind the dialog is blocked");
    app.press("Escape");
    app.wait_until("Escape to cancel", |a| a.h.by_key("device-erase").is_none());

    let gate = backend.state.erase_gate.lock().unwrap();
    click_in_view(&mut app, "feat-erase");
    app.wait_until("the erase confirmation", |a| a.h.by_key("device-erase-confirm").is_some());
    click_in_view(&mut app, "device-erase-confirm");
    app.wait_until("the busy dialog", |a| a.button("Erasing…").is_some());
    app.press("Escape");
    assert!(app.h.by_key("device-erase").is_some(), "a running erase keeps its dialog");
    assert!(app.h.state().devices.erased_devices.is_empty());
    drop(gate);
    app.wait_until("the erased offer", |a| a.role("dialog", &format!("{IOS_NAME} was erased")).is_some());
    assert!(app.h.by_key("device-erase").is_none());
}
