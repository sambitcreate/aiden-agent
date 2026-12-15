//! port-of: tests/e2e/environment-devices-stream.spec.ts

use aiden_core::Platform;
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options};
use aiden_shell::top_bar::ENVIRONMENT_TOGGLE_KEY;

use crate::environment_devices_support::{
    FakeDeviceBackend, IOS_NAME, IOS_UDID, TestPortsGuard, click_in_view, pointer_click,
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
    app.wait_until("the environment panel", |a| a.h.by_key("env-launch-devices").is_some());
    app.click_key("env-launch-devices");
    app.wait_until("devices panel", |a| a.h.by_key("environment-devices-panel").is_some());
}

/// ts: paints MJPEG through the proxy, sends touches, reconnects input, and attaches a screenshot
#[test]
fn paints_mjpeg_through_the_proxy_sends_touches_reconnects_input_and_attaches_a_screenshot() {
    let (mut app, _guard, backend) = setup();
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
    assert_eq!(frame_size, Some((46, 100)));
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

    // The tools drawer opens with focus on Close device tools and closes back to its trigger.
    click_in_view(&mut app, "viewer-tools-toggle");
    app.wait_until("the tools drawer", |a| a.h.by_key("device-tools-drawer-wrapper").is_some());
    assert!(app.h.by_key("close-device-tools").is_some());
    click_in_view(&mut app, "close-device-tools");
    app.wait_until("the tools drawer to close", |a| a.h.by_key("device-tools-drawer-wrapper").is_none());

    // Shutting down asks first; cancelling keeps the session open.
    click_in_view(&mut app, "viewer-shutdown");
    app.wait_until("the shut down confirmation", |a| {
        a.role("alertdialog", &format!("Shut down {IOS_NAME}?")).is_some()
    });
    click_in_view(&mut app, "shutdown-cancel");
    app.wait_until("the confirmation to close", |a| a.h.by_key("device-shutdown-dialog").is_none());
    assert!(app.h.by_key("devices-viewer-screen").is_some());
    assert_eq!(app.h.state().devices.service_state.as_ref().unwrap().sessions.len(), 1);

    // Floating over chat shows the mini-player with the same live stream and takes touches.
    click_in_view(&mut app, "viewer-float");
    app.wait_until("the mini-player", |a| a.h.by_key("device-mini-player").is_some());
    app.wait_until("the floating live screen", |a| {
        a.h.state().devices.ui.frame.is_some()
            && a.h.state().devices.ui.stream_status == aiden_feature_devices::ViewerStreamStatus::Live
    });
    let before_touches = backend.hub_inputs().iter().filter(|i| i.tag == 0x03 && i.body["type"] == "end").count();
    pointer_click(&mut app, "mini-screen");
    app.wait_until("the floating player's touch", |_| {
        backend.hub_inputs().iter().filter(|i| i.tag == 0x03 && i.body["type"] == "end").count() > before_touches
    });
    // Its Close hides it and keeps the session; Dock returns to the tab.
    click_in_view(&mut app, "mini-close");
    app.wait_until("the mini-player to hide", |a| a.h.by_key("device-mini-player").is_none());
    assert_eq!(app.h.state().devices.service_state.as_ref().unwrap().sessions.len(), 1);
    click_in_view(&mut app, "viewer-float");
    app.wait_until("the mini-player", |a| a.h.by_key("device-mini-player").is_some());
    click_in_view(&mut app, "mini-dock");
    app.wait_until("the mini-player to dock", |a| a.h.by_key("device-mini-player").is_none());

    // Escape also docks the floating player.
    click_in_view(&mut app, "viewer-float");
    app.wait_until("the mini-player", |a| a.h.by_key("device-mini-player").is_some());
    app.h.update(|_, tx| tx.focus("device-mini-player", true));
    app.pump();
    app.press("Escape");
    app.wait_until("Escape to dock the mini-player", |a| a.h.by_key("device-mini-player").is_none());

    // Closing the simulator session keeps the simulator running and reopens from the picker.
    click_in_view(&mut app, "viewer-close");
    app.wait_until("the picker", |a| a.role("button", &format!("Open {IOS_NAME}")).is_some());
    assert_eq!(app.h.state().devices.service_state.as_ref().unwrap().sessions.len(), 0);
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
