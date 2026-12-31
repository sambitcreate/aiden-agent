//! port-of: tests/e2e/environment-devices-stream.spec.ts

use std::os::unix::fs::PermissionsExt as _;

use aiden_core::Platform;
use aiden_desktop::environment_ui::launcher::LAUNCHER_MORE_KEY;
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options};
use aiden_protocol::AttachmentKind;
use aiden_shell::top_bar::ENVIRONMENT_TOGGLE_KEY;

use crate::environment_devices_support::{
    FakeDeviceBackend, IOS_NAME, IOS_UDID, TestPortsGuard, button_description, click_in_view, is_pressed,
    pointer_click, pointer_drag,
};

fn setup() -> (AppHarness, TestPortsGuard, FakeDeviceBackend) {
    let backend = FakeDeviceBackend::new();
    let guard = TestPortsGuard::install(backend.clone());
    let mut app = AppHarness::launch(
        Options::default().with_platform(Platform::MacOs).with_env("AIDEN_EXPERIMENTAL_DEVICES", "1"),
    );
    app.finish_lm_studio_onboarding();
    (app, guard, backend)
}

fn open_devices(app: &mut AppHarness) {
    app.click_key(ENVIRONMENT_TOGGLE_KEY);
    app.wait_until("the environment panel", |a| a.h.by_key(LAUNCHER_MORE_KEY).is_some());
    app.click_key(LAUNCHER_MORE_KEY);
    app.click_key("env-launch-devices");
    app.wait_until("devices panel", |a| a.h.by_key("environment-devices-panel").is_some());
}

fn is_live(app: &AppHarness) -> bool {
    let ui = &app.h.state().devices.ui;
    ui.frame.is_some() && ui.stream_status == aiden_feature_devices::ViewerStreamStatus::Live
}

/// rust-only: the viewer's screenshot goes the way of a pasted picture (renderer/components/composer.tsx:3185),
/// so a model that can't see gets its path; one the message does not take leaves no file.
#[test]
fn a_screenshot_goes_by_its_path_to_a_model_that_cant_see() {
    let (mut app, _guard, backend) = setup();
    *backend.state.hub.shared.jpeg_size.lock().unwrap() = Some((390, 844));
    open_devices(&mut app);
    click_in_view(&mut app, "devices-enable-consent");
    app.wait_until("the simulator row", |a| a.role("button", &format!("Open {IOS_NAME}")).is_some());
    app.click_role("button", &format!("Open {IOS_NAME}"));
    app.wait_until("the live viewer", is_live);
    crate::attachments_contract::by_path::set_vision(&mut app, false);

    click_in_view(&mut app, "viewer-screenshot");
    app.wait_until("the screenshot", |a| !a.state().composer.attachments.is_empty());
    let attachment = app.state().composer.attachments[0].clone();
    assert_eq!(attachment.kind, AttachmentKind::Text);
    assert_eq!(attachment.name.to_string(), format!("{IOS_NAME} screenshot.png"));
    let text = attachment.text.expect("the path").to_string();
    let file = std::path::PathBuf::from(text.strip_prefix("Image file path: ").expect("the path"));
    let mode = std::fs::metadata(&file).expect("the picture").permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    assert!(std::fs::read(&file).expect("the picture").starts_with(b"\x89PNG"));

    // A message on its way takes nothing more.
    app.h.update(|s, _| s.composer.sending = true);
    click_in_view(&mut app, "viewer-screenshot");
    app.wait_until("the refusal", |a| a.has_text_containing("The chat composer is not available."));
    app.h.update(|s, _| s.composer.sending = false);
    assert_eq!(app.state().composer.attachments.len(), 1);
    let left = std::fs::read_dir(file.parent().expect("its folder")).expect("the folder");
    assert_eq!(left.count(), 1);
}

/// ts: paints MJPEG through the proxy, sends touches, reconnects input, and attaches a screenshot
#[test]
fn paints_mjpeg_through_the_proxy_sends_touches_reconnects_input_and_attaches_a_screenshot() {
    let (mut app, _guard, backend) = setup();
    // An iPhone-sized picture, so the floating player has a real size to move and snap.
    *backend.state.hub.shared.jpeg_size.lock().unwrap() = Some((390, 844));
    open_devices(&mut app);
    click_in_view(&mut app, "devices-enable-consent");
    app.wait_until("the simulator row", |a| a.role("button", &format!("Open {IOS_NAME}")).is_some());
    app.click_role("button", &format!("Open {IOS_NAME}"));
    app.wait_until("the device viewer", |a| a.h.by_key("devices-viewer-screen").is_some());

    // The live MJPEG stream flows through the real loopback proxy: the decoded frame is painted
    // and the viewer reports Live.
    app.wait_until("the live frame", |a| {
        let devices = &a.h.state().devices;
        devices.ui.frame.is_some() && devices.ui.stream_status == aiden_feature_devices::ViewerStreamStatus::Live
    });
    let frame_size = app.h.state().devices.ui.frame_size;
    assert_eq!(frame_size, Some((390, 844)));
    let requests = backend.hub_requests();
    let stream = requests
        .iter()
        .find(|r| r.path == format!("/vendor/serve-sim/helper/{IOS_UDID}/stream.mjpeg"))
        .expect("the viewer fetched stream.mjpeg through the proxy");
    assert!(!stream.query.contains("t=") && !stream.query.contains("host="), "grant stripped: {}", stream.query);
    assert_eq!(stream.cookie, None);
    assert!(
        stream.origin.as_deref().is_none_or(|origin| origin.starts_with("http://127.0.0.1:")),
        "hub origin: {:?}",
        stream.origin
    );

    // A click on the screen sends a begin/end touch pair over the proxy's WebSocket input socket.
    pointer_click(&mut app, "devices-viewer-screen");
    app.wait_until("the touch begin/end on connection 1", |a| {
        let _ = &a;
        let inputs = backend.hub_inputs();
        inputs.iter().any(|i| i.connection == 1 && i.tag == 0x03 && i.body["type"] == "begin")
            && inputs.iter().any(|i| i.connection == 1 && i.tag == 0x03 && i.body["type"] == "end")
    });

    // The fake hub drops the first input socket after that touch; the client reconnects and keeps
    // sending input on the new connection.
    app.wait_until("the reconnected input socket", |_| backend.hub_input_opens() >= 2);
    app.wait_until("Live after the input reconnect", |a| {
        a.h.state().devices.ui.stream_status == aiden_feature_devices::ViewerStreamStatus::Live
    });
    pointer_click(&mut app, "devices-viewer-screen");
    app.wait_until("a touch end on the reconnected socket", |_| {
        backend.hub_inputs().iter().any(|i| i.connection != 1 && i.tag == 0x03 && i.body["type"] == "end")
    });
    // No grant token or cookie ever reaches the hub, and the hub's own origin is presented.
    for request in backend.hub_requests() {
        assert!(!request.query.contains("t=") && !request.query.contains("host="), "leaked grant: {}", request.query);
        assert_eq!(request.cookie, None);
        if let Some(origin) = &request.origin {
            assert!(origin.starts_with("http://127.0.0.1:"), "unexpected origin {origin}");
        }
    }

    // Screenshot to chat fetches real PNG bytes from the hub and puts them in the composer.
    click_in_view(&mut app, "viewer-screenshot");
    app.wait_until("the screenshot chip", |a| a.button(&format!("Remove {IOS_NAME} screenshot.png")).is_some());
    assert!(backend.hub_calls().iter().any(|(_, url, _)| url.ends_with("/vendor/serve-sim/api/screenshot")));

    // The compatibility stream cannot be framed in 3D; the reason stays reachable by keyboard.
    assert!(app.is_disabled("button", "3D view") && !is_pressed(&app, "3D view"));
    assert_eq!(
        button_description(&app, "3D view").as_deref(),
        Some("3D view unavailable with the compatibility stream")
    );
    app.h.update(|_, tx| tx.focus("viewer-mode-3d", true));
    app.pump();
    assert_eq!(app.h.focused().as_deref(), Some("viewer-mode-3d"));
    // The flat view is what is showing.
    assert!(is_pressed(&app, "Flat view"));

    // The tools drawer takes focus on open and hands it back on Escape.
    click_in_view(&mut app, "viewer-tools-toggle");
    app.wait_until("the tools drawer to take focus", |a| a.h.focused().as_deref() == Some("close-device-tools"));
    app.press("Escape");
    app.wait_until("the tools drawer to close", |a| a.h.by_key("device-tools-drawer").is_none());
    assert_eq!(app.h.focused().as_deref(), Some("viewer-tools-toggle"));

    // Shutting down asks first; cancelling keeps the session open.
    click_in_view(&mut app, "viewer-shutdown");
    app.wait_until("the shut down confirmation", |a| {
        a.role("alertdialog", &format!("Shut down {IOS_NAME}?")).is_some()
    });
    click_in_view(&mut app, "device-shutdown-cancel");
    app.wait_until("the confirmation to close", |a| a.h.by_key("device-shutdown").is_none());
    assert!(is_live(&app));
    assert_eq!(app.h.state().devices.service_state.as_ref().unwrap().sessions.len(), 1);

    // Rename the tab inline; Enter keeps the new name.
    let (x, y) = app.role("tab", IOS_NAME).expect("the device tab").center();
    app.h.click_at(x, y);
    app.h.click_at(x, y);
    app.pump();
    app.wait_until("the name field", |a| a.role("textbox", "Device tab name").is_some());
    assert_eq!(app.h.focused().as_deref(), Some("device-tab-rename"));
    app.fill("device-tab-rename", "Checkout flow");
    app.press("Enter");
    app.wait_until("the renamed tab", |a| a.has_state("tab", "Checkout flow", "selected"));

    // Float it over the chat: the panel steps aside and the player streams and takes input.
    let touch_ends = || backend.hub_inputs().iter().filter(|i| i.tag == 0x03 && i.body["type"] == "end").count();
    let before = touch_ends();
    app.click_button("Float over chat");
    app.wait_until("the panel to step aside", |a| a.h.by_key("environment-devices-panel").is_none());
    app.wait_until("the mini-player", |a| a.h.by_key("device-mini-player").is_some());
    assert!(app.role("group", "Move Checkout flow").is_some());
    app.wait_until("the floating live screen", |a| is_live(a) && a.role("status", "Live").is_some());
    app.wait_until("the floating input socket", |a| a.h.state().devices.ui.input_connected);
    pointer_click(&mut app, "mini-screen");
    app.wait_until("the floating player's touch", |_| touch_ends() > before);

    // Dragging stays inside the chat; a drop near the top-left corner snaps into it.
    app.wait_for_toasts_to_clear();
    let player = |app: &AppHarness| app.h.by_key("device-mini-player").expect("the mini-player").info.rect;
    let [handle_x, handle_y, _, handle_h] = app.h.by_key("mini-move-handle").expect("the handle").info.rect;
    let [area_x, area_y, ..] = app.h.state().devices.ui.mini_player_area.expect("the chat area").map(|v| v as f32);
    let grab = (handle_x + 10.0, handle_y + handle_h / 2.0);
    let [left, top, ..] = player(&app);
    assert!(left - area_x > 40.0, "the player starts away from the left edge");
    let drop = (area_x + 20.0 + grab.0 - left, area_y + 30.0 + grab.1 - top);
    pointer_drag(&mut app, grab, drop, 12);
    app.wait_until("the player to snap", |a| (player(a)[0] - area_x).round() == 12.0);
    let floated = player(&app);

    // Escape on the player docks it back into its tab.
    app.h.update(|_, tx| tx.focus("mini-move-handle", true));
    app.pump();
    app.press("Escape");
    app.wait_until("Escape to dock the mini-player", |a| a.h.by_key("device-mini-player").is_none());
    app.wait_until("the docked live screen", |a| a.h.by_key("devices-viewer-screen").is_some() && is_live(a));
    assert!(app.has_state("tab", "Checkout flow", "selected"));

    // The floating size and position belong to the window and survive docking.
    let (x, y) = app.role("tab", "Checkout flow").expect("the device tab").center();
    app.h.rt.secondary_down(x, y);
    app.h.rt.secondary_up(x, y);
    app.pump();
    app.click_role("menuitem", "Float over chat");
    app.wait_until("the mini-player", |a| a.h.by_key("device-mini-player").is_some());
    assert_eq!(player(&app)[0].round(), floated[0].round());
    app.click_button("Dock device in its tab");
    app.wait_until("the mini-player to dock", |a| a.h.by_key("device-mini-player").is_none());

    // Closing the tab ends the viewer session without shutting the simulator down, and it stays closed.
    app.click_button("Close Checkout flow tab");
    app.wait_until("the tab to close", |a| a.role("tab", "Checkout flow").is_none());
    app.wait_until("the session to end", |a| {
        a.h.state().devices.service_state.as_ref().is_some_and(|state| state.sessions.is_empty())
    });
    assert!(!backend.commands().iter().any(|(_, args)| args.iter().any(|arg| arg == "shutdown")));
    if app.h.by_key("environment-devices-panel").is_none() {
        app.wait_until("the launcher", |a| a.h.by_key(LAUNCHER_MORE_KEY).is_some());
        app.click_key(LAUNCHER_MORE_KEY);
        app.click_key("env-launch-devices");
    }
    let open = format!("Open {IOS_NAME}");
    app.wait_until("the picker", |a| a.button(&open).is_some());
    assert!(app.role("tab", "Checkout flow").is_none());

    // Opening the same device again in this chat brings back its saved name.
    app.click_button(&open);
    app.wait_until("the saved name", |a| a.has_state("tab", "Checkout flow", "selected"));
    app.click_button("Close simulator");
    app.wait_until("the picker", |a| a.button(&open).is_some());
    assert!(app.h.state().devices.service_state.as_ref().unwrap().devices.iter().any(|d| d.booted));
}

// Extra coverage: touches and typing land on the picture itself, and deleting the chat ends its
// simulator session and stream while the simulator keeps running.
#[test]
fn the_screen_keeps_the_devices_shape_takes_typing_and_closes_with_its_chat() {
    let backend = FakeDeviceBackend::new();
    let _guard = TestPortsGuard::install(backend.clone());
    let mut app = AppHarness::launch(
        Options::default()
            .with_platform(Platform::MacOs)
            .with_workspace("Aiden E2E workspace")
            .with_env("AIDEN_EXPERIMENTAL_DEVICES", "1"),
    );
    app.finish_lm_studio_onboarding();
    app.send("Hello before simulators.");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    open_devices(&mut app);
    click_in_view(&mut app, "devices-enable-consent");
    app.wait_until("the simulator row", |a| a.role("button", &format!("Open {IOS_NAME}")).is_some());
    app.click_role("button", &format!("Open {IOS_NAME}"));
    app.wait_until("the live frame", |a| {
        let ui = &a.h.state().devices.ui;
        ui.frame.is_some() && ui.input_connected
    });

    // The element that takes touches has the frame's 46×100 shape, so nothing is stretched and no
    // touch can land beside the picture.
    let shape = |app: &AppHarness, key: &str| {
        let [_, _, width, height] = app.h.by_key(key).expect("the screen").info.rect;
        height / width
    };
    let ratio = shape(&app, "devices-viewer-screen");
    assert!((ratio - 100.0 / 46.0).abs() < 0.03, "the screen is {ratio} times as tall as wide");

    // The fake hub drops the first input socket after a touch; typing goes to the next one.
    pointer_click(&mut app, "devices-viewer-screen");
    app.wait_until("the reconnected input socket", |a| {
        backend.hub_input_opens() >= 2 && a.h.state().devices.ui.input_connected
    });
    app.type_text("aB");
    app.press("ArrowUp");
    let usages = |backend: &FakeDeviceBackend| -> Vec<(String, u64)> {
        let keys = backend.hub_inputs().into_iter().filter(|input| input.tag == 0x06);
        keys.map(|k| (k.body["type"].as_str().unwrap_or_default().to_owned(), k.body["usage"].as_u64().unwrap_or(0)))
            .collect()
    };
    app.wait_until("the typed keys", |_| usages(&backend).len() >= 8);
    let press = |usage: u64| [("down".to_owned(), usage), ("up".to_owned(), usage)];
    let shifted =
        [("down".to_owned(), 0xe1), ("down".to_owned(), 0x05), ("up".to_owned(), 0x05), ("up".to_owned(), 0xe1)];
    assert_eq!(usages(&backend), [&press(0x04)[..], &shifted, &press(0x52)].concat());

    click_in_view(&mut app, "viewer-float");
    app.wait_until("the mini-player", |a| a.h.by_key("mini-frame").is_some());
    let ratio = shape(&app, "mini-screen");
    assert!((ratio - 100.0 / 46.0).abs() < 0.03, "the floating screen is {ratio} times as tall as wide");

    let chat_id = app.h.state().devices.service_state.as_ref().unwrap().sessions[0].chat_id.clone();
    app.h.update(|s, _| aiden_shell::host::SidebarHost::delete_chat(s, &chat_id).expect("the chat is deleted"));
    app.wait_until("the deleted chat's session to close", |a| {
        let devices = &a.h.state().devices;
        devices.service_state.as_ref().is_some_and(|state| state.sessions.is_empty())
            && devices.service.try_lock().is_ok_and(|service| service.sessions.is_empty())
    });
    assert!(app.h.by_key("device-mini-player").is_none());
    assert!(app.h.state().devices.ui.frame.is_none());
    assert!(app.h.state().devices.service_state.as_ref().unwrap().devices.iter().any(|d| d.booted));
}
