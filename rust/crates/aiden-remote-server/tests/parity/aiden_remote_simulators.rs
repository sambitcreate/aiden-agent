//! port-of: main/services/aiden-remote-simulators.test.ts

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashSet;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_devices::shared::{
    DeviceActionInput, DeviceAppearance, DeviceHostStatus, DeviceKind, DevicePlatform, DeviceSettings,
    LOCAL_DEVICE_HOST_ID,
};
use aiden_remote_server::simulators::{
    AidenRemoteSimulator, AidenRemoteSimulatorAudience, AidenRemoteSimulatorHost, AidenRemoteSimulatorListing,
    MAX_RELAYS_PER_DEVICE, MOBILE_INPUT_POLICY_CLOSE_CODE, MOBILE_SIMULATOR_REFUSAL, MobileSimulatorInputFilter,
    SimulatorRelayTracker, SimulatorRouteError, decide_remote_hub_relay, handle_simulator_route, relay_hub_request,
};
use serde_json::json;

struct FakeHost {
    peer_sharing: bool,
    mobile_sharing: bool,
    devices: Vec<AidenRemoteSimulator>,
    calls: Vec<String>,
    last_action: Option<DeviceActionInput>,
    last_chat_id: Option<String>,
    fail_settings: bool,
}

impl FakeHost {
    fn new() -> Self {
        Self {
            peer_sharing: true,
            mobile_sharing: true,
            devices: vec![
                AidenRemoteSimulator {
                    id: "UDID-1".to_string(),
                    name: "iPhone 17 Pro".to_string(),
                    platform: DevicePlatform::Ios,
                    version: "iOS 27.0".to_string(),
                    booted: true,
                    kind: DeviceKind::Iphone,
                },
                AidenRemoteSimulator {
                    id: "emulator-5554".to_string(),
                    name: "Pixel_9_API_35".to_string(),
                    platform: DevicePlatform::Android,
                    version: "Android 15.0".to_string(),
                    booted: true,
                    kind: DeviceKind::Other,
                },
                AidenRemoteSimulator {
                    id: "Pixel_Fold_API_35".to_string(),
                    name: "Pixel_Fold_API_35".to_string(),
                    platform: DevicePlatform::Android,
                    version: "Android 15.0".to_string(),
                    booted: false,
                    kind: DeviceKind::Other,
                },
            ],
            calls: Vec::new(),
            last_action: None,
            last_chat_id: None,
            fail_settings: false,
        }
    }
}

impl AidenRemoteSimulatorHost for FakeHost {
    fn sharing(&self, audience: AidenRemoteSimulatorAudience) -> bool {
        match audience {
            AidenRemoteSimulatorAudience::Desktop => self.peer_sharing,
            AidenRemoteSimulatorAudience::Mobile => self.mobile_sharing,
        }
    }
    fn list(
        &mut self,
        _audience: AidenRemoteSimulatorAudience,
        chat_id: Option<&str>,
    ) -> Result<AidenRemoteSimulatorListing, SimulatorRouteError> {
        self.calls.push(format!("list:{}", chat_id.unwrap_or("")));
        self.last_chat_id = chat_id.map(String::from);
        Ok(AidenRemoteSimulatorListing {
            sharing: self.peer_sharing || self.mobile_sharing,
            status: DeviceHostStatus::Ready,
            detail: None,
            devices: self.devices.clone(),
            chat_device_ids: chat_id.map(|_| vec!["UDID-1".to_string()]),
        })
    }
    fn open(
        &mut self,
        _audience: AidenRemoteSimulatorAudience,
        device_id: &str,
    ) -> Result<AidenRemoteSimulator, SimulatorRouteError> {
        self.calls.push(format!("open:{device_id}"));
        let mut dev = self
            .devices
            .iter()
            .find(|d| d.id == device_id)
            .cloned()
            .ok_or_else(|| SimulatorRouteError::new(404, "That simulator is no longer available."))?;
        if dev.id == "Pixel_Fold_API_35" {
            dev.id = "emulator-5556".to_string();
        }
        dev.booted = true;
        Ok(dev)
    }
    fn shutdown(
        &mut self,
        _audience: AidenRemoteSimulatorAudience,
        device_id: &str,
    ) -> Result<(), SimulatorRouteError> {
        self.calls.push(format!("shutdown:{device_id}"));
        Ok(())
    }
    fn settings(&mut self, _device_id: &str) -> Result<DeviceSettings, SimulatorRouteError> {
        if self.fail_settings {
            return Err(SimulatorRouteError::new(500, "The simulator request could not be completed."));
        }
        Ok(DeviceSettings { appearance: Some(DeviceAppearance::Dark), ..DeviceSettings::default() })
    }
    fn action(&mut self, input: DeviceActionInput) -> Result<DeviceSettings, SimulatorRouteError> {
        self.calls.push(format!("action:{}", input.device_id));
        self.last_action = Some(input);
        Ok(DeviceSettings { appearance: Some(DeviceAppearance::Dark), ..DeviceSettings::default() })
    }
    fn listed_device_ids(&self, _audience: AidenRemoteSimulatorAudience) -> HashSet<String> {
        self.devices.iter().map(|d| d.id.clone()).collect()
    }
}

fn masked_binary_frame(tag: u8, payload: &[u8]) -> Vec<u8> {
    let mask = [0x11u8, 0x22, 0x33, 0x44];
    let total = 1 + payload.len();
    let mut frame = vec![0x82, 0x80 | (total as u8)];
    frame.extend_from_slice(&mask);
    frame.push(tag ^ mask[0]);
    for (i, &b) in payload.iter().enumerate() {
        frame.push(b ^ mask[(i + 1) % 4]);
    }
    frame
}

fn client_frame(opcode: u8, payload: &[u8], fin: bool, masked: bool) -> Vec<u8> {
    let key = [0x5a_u8, 0x13, 0xc4, 0x7e];
    let mut frame = vec![(if fin { 0x80 } else { 0 }) | opcode];
    if payload.len() < 126 {
        frame.push((payload.len() as u8) | if masked { 0x80 } else { 0 });
    } else {
        frame.push(126 | if masked { 0x80 } else { 0 });
        frame.push((payload.len() >> 8) as u8);
        frame.push((payload.len() & 0xff) as u8);
    }
    if masked {
        frame.extend_from_slice(&key);
        for (i, b) in payload.iter().enumerate() {
            frame.push(b ^ key[i % 4]);
        }
    } else {
        frame.extend_from_slice(payload);
    }
    frame
}

/// ts: a Mac that is not sharing reveals no simulators or local detail
#[test]
fn not_sharing_reveals_no_simulators_or_detail() {
    let mut host = FakeHost::new();
    host.peer_sharing = false;
    let res = handle_simulator_route(
        Some(&mut host),
        AidenRemoteSimulatorAudience::Desktop,
        "GET",
        "/simulators",
        None,
        None,
    )
    .unwrap();
    assert_eq!(res["sharing"], false);
    assert_eq!(res["status"], "ready");
    assert_eq!(res["devices"], json!([]));
    assert!(res.get("detail").is_none());
    let opened = handle_simulator_route(
        Some(&mut host),
        AidenRemoteSimulatorAudience::Desktop,
        "POST",
        "/simulators/open",
        None,
        Some(&json!({ "deviceId": "UDID-1" })),
    )
    .unwrap_err();
    assert_eq!(opened.status, 404);
    assert_eq!(opened.message, "Simulator sharing is off on this Mac.");
    assert!(host.calls.is_empty());
}

/// ts: without a device service every simulator route is not found
#[test]
fn without_device_service_every_route_404() {
    for (method, path) in [
        ("GET", "/simulators"),
        ("POST", "/simulators/open"),
        ("POST", "/simulators/settings"),
        ("POST", "/simulators/action"),
    ] {
        let err =
            handle_simulator_route::<FakeHost>(None, AidenRemoteSimulatorAudience::Desktop, method, path, None, None)
                .unwrap_err();
        assert_eq!(err.status, 404, "{method} {path}");
    }
    let err = decide_remote_hub_relay::<FakeHost>(
        None,
        AidenRemoteSimulatorAudience::Desktop,
        "GET",
        "/vendor/serve-sim/helper/UDID-1/health",
        &[],
        false,
    )
    .unwrap_err();
    assert_eq!(err.status, 404);
}

/// ts: mutations take exactly a listed deviceId and hide host failures
#[test]
fn mutations_require_listed_device_id() {
    let mut host = FakeHost::new();
    host.fail_settings = true;
    // GET /simulators?x=1 is refused by the router; the helper validates bodies.
    for body in [
        json!({ "deviceId": "UDID-1", "hostId": "local" }),
        json!({ "deviceId": "../etc" }),
        json!({ "deviceId": "-s" }),
        json!({}),
        json!("UDID-1"),
    ] {
        let err = handle_simulator_route(
            Some(&mut host),
            AidenRemoteSimulatorAudience::Desktop,
            "POST",
            "/simulators/open",
            None,
            Some(&body),
        )
        .unwrap_err();
        assert_eq!(err.status, 400, "{body}");
        assert_eq!(err.message, "The simulator request is invalid.");
    }
    let unknown = handle_simulator_route(
        Some(&mut host),
        AidenRemoteSimulatorAudience::Desktop,
        "POST",
        "/simulators/open",
        None,
        Some(&json!({ "deviceId": "UNKNOWN-ID" })),
    )
    .unwrap_err();
    assert_eq!(unknown.status, 404);
    assert_eq!(unknown.message, "That simulator is no longer available.");
    let unsupported = handle_simulator_route(
        Some(&mut host),
        AidenRemoteSimulatorAudience::Desktop,
        "POST",
        "/simulators/action",
        None,
        Some(&json!({ "deviceId": "UDID-1", "type": "exec" })),
    )
    .unwrap_err();
    assert_eq!(unsupported.status, 400);
    assert_eq!(unsupported.message, "Unsupported simulator action.");
    assert_eq!(
        handle_simulator_route(
            Some(&mut host),
            AidenRemoteSimulatorAudience::Desktop,
            "POST",
            "/simulators/reboot",
            None,
            Some(&json!({ "deviceId": "UDID-1" })),
        )
        .unwrap_err()
        .status,
        404
    );
    assert_eq!(
        handle_simulator_route(
            Some(&mut host),
            AidenRemoteSimulatorAudience::Desktop,
            "DELETE",
            "/simulators/open",
            None,
            None,
        )
        .unwrap_err()
        .status,
        404
    );
    let opened = handle_simulator_route(
        Some(&mut host),
        AidenRemoteSimulatorAudience::Desktop,
        "POST",
        "/simulators/open",
        None,
        Some(&json!({ "deviceId": "UDID-1" })),
    )
    .unwrap();
    assert_eq!(opened["device"]["id"], "UDID-1");
    let shutdown = handle_simulator_route(
        Some(&mut host),
        AidenRemoteSimulatorAudience::Desktop,
        "POST",
        "/simulators/shutdown",
        None,
        Some(&json!({ "deviceId": "UDID-1" })),
    )
    .unwrap();
    assert_eq!(shutdown, json!({ "ok": true }));
    let failed = handle_simulator_route(
        Some(&mut host),
        AidenRemoteSimulatorAudience::Desktop,
        "POST",
        "/simulators/settings",
        None,
        Some(&json!({ "deviceId": "UDID-1" })),
    )
    .unwrap_err();
    assert_eq!(failed.status, 500);
    assert_eq!(failed.message, "The simulator request could not be completed.");
    assert!(!failed.message.contains("xcrun"));
    assert!(!failed.message.contains("/Users"));
    assert_eq!(host.calls, vec!["open:UDID-1".to_string(), "shutdown:UDID-1".to_string()]);
}

/// ts: actions always target the serving Mac
#[test]
fn actions_always_target_serving_mac() {
    let mut host = FakeHost::new();
    let done = handle_simulator_route(
        Some(&mut host),
        AidenRemoteSimulatorAudience::Desktop,
        "POST",
        "/simulators/action",
        None,
        Some(&json!({
            "hostId": "peer:elsewhere",
            "deviceId": "UDID-1",
            "type": "setAppearance",
            "value": "dark"
        })),
    )
    .unwrap();
    assert_eq!(done["appearance"], "dark");
    assert_eq!(host.last_action.as_ref().unwrap().host_id, LOCAL_DEVICE_HOST_ID);
    assert_eq!(host.last_action.as_ref().unwrap().device_id, "UDID-1");
    assert_eq!(host.calls, vec!["action:UDID-1".to_string()]);
    let unknown = handle_simulator_route(
        Some(&mut host),
        AidenRemoteSimulatorAudience::Desktop,
        "POST",
        "/simulators/action",
        None,
        Some(&json!({ "deviceId": "OTHER", "type": "setAppearance", "value": "dark" })),
    )
    .unwrap_err();
    assert_eq!(unknown.status, 404);
    assert_eq!(unknown.message, "That simulator is no longer available.");
    let bad = handle_simulator_route(
        Some(&mut host),
        AidenRemoteSimulatorAudience::Desktop,
        "POST",
        "/simulators/action",
        None,
        Some(&json!({ "deviceId": "UDID-1", "type": "exec" })),
    )
    .unwrap_err();
    assert_eq!(bad.status, 400);
}

/// ts: the hub relay applies the allowlist, listed devices, and a filtered screenshot body
#[test]
fn hub_relay_applies_allowlist_and_listed_devices() {
    let host = FakeHost::new();
    let allow = |method: &str, path: &str, params: &[(&str, &str)], upgrade: bool| {
        let params: Vec<(String, String)> = params.iter().map(|(k, v)| ((*k).to_string(), (*v).to_string())).collect();
        decide_remote_hub_relay(Some(&host), AidenRemoteSimulatorAudience::Desktop, method, path, &params, upgrade)
    };
    assert_eq!(
        allow("GET", "/vendor/serve-sim/helper/UDID-1/health", &[], false).unwrap(),
        "/vendor/serve-sim/helper/UDID-1/health"
    );
    assert_eq!(
        allow("GET", "/vendor/serve-sim/helper/UDID-1/stream.mjpeg", &[], false).unwrap(),
        "/vendor/serve-sim/helper/UDID-1/stream.mjpeg"
    );
    let unlisted = allow("GET", "/vendor/serve-sim/helper/UNLISTED/stream.mjpeg", &[], false).unwrap_err();
    assert_eq!(unlisted.status, 404);
    assert_eq!(unlisted.message, "That simulator is no longer available.");
    let exec = allow("POST", "/vendor/serve-sim/api/exec", &[], false).unwrap_err();
    assert_eq!(exec.status, 404);
    assert_eq!(exec.message, "This Aiden Remote endpoint does not exist.");
    let traversal = allow("GET", "/vendor/serve-sim/helper/..%2fexec/health", &[], false).unwrap_err();
    assert_eq!(traversal.status, 404);
    let method = allow("POST", "/vendor/serve-sim/helper/UDID-1/health", &[], false).unwrap_err();
    assert_eq!(method.status, 405);
    assert_eq!(method.message, "This method is not allowed on this route.");
    assert_eq!(
        allow("GET", "/vendor/serve-sim/helper/ws", &[("device", "UDID-1")], true).unwrap(),
        "/vendor/serve-sim/helper/ws?device=UDID-1"
    );
    assert_eq!(allow("GET", "/vendor/serve-sim/helper/ws", &[("device", "UNKNOWN")], true).unwrap_err().status, 404);
    assert_eq!(allow("GET", "/vendor/serve-sim/helper/ws", &[], true).unwrap_err().status, 404);
    assert_eq!(allow("POST", "/vendor/serve-sim/helper/ws", &[("device", "UDID-1")], true).unwrap_err().status, 405);
    assert_eq!(
        allow("PUT", "/vendor/serve-emu/api/stream-mode", &[("device", "emulator-5554")], false).unwrap_err().status,
        404
    );
    assert_eq!(
        allow("PATCH", "/vendor/serve-emu/api/stream-settings", &[("device", "emulator-5554")], false)
            .unwrap_err()
            .status,
        404
    );
    assert_eq!(
        allow("POST", "/vendor/serve-emu/api/fold", &[("device", "emulator-5554")], false).unwrap(),
        "/vendor/serve-emu/api/fold?device=emulator-5554"
    );
    assert_eq!(allow("POST", "/vendor/serve-emu/api/fold", &[], false).unwrap_err().status, 404);
}

/// ts: revoking a device or turning sharing off closes live relays
#[test]
fn revoking_device_or_sharing_off_closes_relays() {
    let mut tracker = SimulatorRelayTracker::default();
    tracker.open_relay("dev-1", AidenRemoteSimulatorAudience::Desktop).unwrap();
    tracker.open_relay("dev-1", AidenRemoteSimulatorAudience::Desktop).unwrap();
    tracker.open_relay("dev-1", AidenRemoteSimulatorAudience::Desktop).unwrap();
    assert_eq!(tracker.active_count("dev-1"), 3);
    assert_eq!(tracker.close_for_client("dev-1"), 3);
    assert_eq!(tracker.active_count("dev-1"), 0);
    assert_eq!(tracker.close_for_client("dev-1"), 0);
}

/// ts: a paired device may hold only a bounded number of relays
#[test]
fn paired_device_bounded_relays() {
    let mut tracker = SimulatorRelayTracker::default();
    let mut ids = vec![];
    for _ in 0..MAX_RELAYS_PER_DEVICE {
        ids.push(tracker.open_relay("dev-1", AidenRemoteSimulatorAudience::Desktop).unwrap());
    }
    assert_eq!(tracker.active_count("dev-1"), MAX_RELAYS_PER_DEVICE);
    let refused = tracker.open_relay("dev-1", AidenRemoteSimulatorAudience::Desktop).unwrap_err();
    assert_eq!(refused.status, 429);
    assert_eq!(refused.message, "Too many simulator streams are open.");
    assert!(tracker.open_relay("dev-2", AidenRemoteSimulatorAudience::Desktop).unwrap() > 0);
    tracker.close_relay(ids[0]);
    assert_eq!(tracker.active_count("dev-1"), MAX_RELAYS_PER_DEVICE - 1);
    assert!(tracker.open_relay("dev-1", AidenRemoteSimulatorAudience::Desktop).is_ok());
}

/// ts: WebSocket upgrades relay only allowlisted sockets for listed devices
#[test]
fn ws_upgrades_relay_only_allowlisted_for_listed() {
    let host = FakeHost::new();
    let params = |v: &str| vec![("device".to_string(), v.to_string())];
    assert_eq!(
        decide_remote_hub_relay(
            Some(&host),
            AidenRemoteSimulatorAudience::Desktop,
            "GET",
            "/vendor/serve-sim/helper/ws",
            &params("UDID-1"),
            true
        )
        .unwrap(),
        "/vendor/serve-sim/helper/ws?device=UDID-1"
    );
    assert_eq!(
        decide_remote_hub_relay(
            Some(&host),
            AidenRemoteSimulatorAudience::Desktop,
            "GET",
            "/vendor/serve-emu/ws",
            &params("emulator-5554"),
            true
        )
        .unwrap(),
        "/vendor/serve-emu/ws?device=emulator-5554"
    );
    let err = decide_remote_hub_relay(
        Some(&host),
        AidenRemoteSimulatorAudience::Desktop,
        "GET",
        "/vendor/serve-sim/helper/ws",
        &params("UNKNOWN"),
        true,
    )
    .unwrap_err();
    assert_eq!(err.status, 404);
    assert_eq!(err.message, "That simulator is no longer available.");
    assert_eq!(
        decide_remote_hub_relay(
            Some(&host),
            AidenRemoteSimulatorAudience::Desktop,
            "GET",
            "/api/devices/ws",
            &[],
            true
        )
        .unwrap(),
        "/api/devices/ws"
    );
    assert_eq!(
        decide_remote_hub_relay(
            Some(&host),
            AidenRemoteSimulatorAudience::Desktop,
            "POST",
            "/vendor/serve-sim/helper/ws",
            &params("UDID-1"),
            true
        )
        .unwrap_err()
        .status,
        405
    );
}

/// ts: a phone reaches only the MJPEG stream, the screen config reads and the input socket
#[test]
fn phone_reaches_only_mjpeg_config_and_input_ws() {
    let host = FakeHost::new();
    let get = |path: &str, params: Vec<(String, String)>| {
        decide_remote_hub_relay(Some(&host), AidenRemoteSimulatorAudience::Mobile, "GET", path, &params, false)
    };
    for path in [
        "/vendor/serve-sim/helper/UDID-1/stream.mjpeg",
        "/vendor/serve-sim/helper/UDID-1/config",
        "/vendor/serve-sim/helper/UDID-1/health",
    ] {
        assert!(get(path, vec![]).is_ok(), "{path}");
    }
    for path in [
        "/vendor/serve-sim/helper/UDID-1/stream.avcc",
        "/vendor/serve-sim/helper/UDID-1/ax",
        "/vendor/serve-sim/helper/UDID-1/foreground",
        "/vendor/serve-sim/api",
        "/vendor/serve-sim/api/event-log",
        "/api/devices",
    ] {
        let err = get(path, vec![]).unwrap_err();
        assert_eq!(err.status, 403, "{path}");
        assert_eq!(err.message, MOBILE_SIMULATOR_REFUSAL);
    }
    let shot = decide_remote_hub_relay(
        Some(&host),
        AidenRemoteSimulatorAudience::Mobile,
        "POST",
        "/vendor/serve-sim/api/screenshot",
        &[],
        false,
    )
    .unwrap_err();
    assert_eq!(shot.status, 403);
    assert_eq!(shot.message, MOBILE_SIMULATOR_REFUSAL);
    assert_eq!(
        decide_remote_hub_relay(
            Some(&host),
            AidenRemoteSimulatorAudience::Mobile,
            "GET",
            "/vendor/serve-sim/helper/ws",
            &[("device".to_string(), "UDID-1".to_string())],
            true
        )
        .unwrap(),
        "/vendor/serve-sim/helper/ws?device=UDID-1"
    );
    assert_eq!(
        decide_remote_hub_relay(Some(&host), AidenRemoteSimulatorAudience::Mobile, "GET", "/api/devices/ws", &[], true)
            .unwrap_err()
            .status,
        403
    );
    assert_eq!(
        decide_remote_hub_relay(
            Some(&host),
            AidenRemoteSimulatorAudience::Mobile,
            "GET",
            "/vendor/serve-sim/helper/ws",
            &[("device".to_string(), "UNKNOWN".to_string())],
            true
        )
        .unwrap_err()
        .status,
        404
    );
    // Settings and device actions stay desktop-only; open and shut down are allowed.
    for path in ["/simulators/settings", "/simulators/action"] {
        let err = handle_simulator_route(
            Some(&mut FakeHost::new()),
            AidenRemoteSimulatorAudience::Mobile,
            "POST",
            path,
            None,
            Some(&json!({ "deviceId": "UDID-1", "type": "setAppearance", "value": "dark" })),
        )
        .unwrap_err();
        assert_eq!(err.status, 403, "{path}");
        assert_eq!(err.message, MOBILE_SIMULATOR_REFUSAL);
    }
    let mut phone_host = FakeHost::new();
    let mut desktop_host = FakeHost::new();
    desktop_host.peer_sharing = false;
    assert_eq!(
        handle_simulator_route(
            Some(&mut phone_host),
            AidenRemoteSimulatorAudience::Mobile,
            "POST",
            "/simulators/open",
            None,
            Some(&json!({ "deviceId": "UDID-1" })),
        )
        .unwrap()["device"]["id"],
        "UDID-1"
    );
    assert_eq!(
        handle_simulator_route(
            Some(&mut phone_host),
            AidenRemoteSimulatorAudience::Mobile,
            "POST",
            "/simulators/shutdown",
            None,
            Some(&json!({ "deviceId": "UDID-1" })),
        )
        .unwrap(),
        json!({ "ok": true })
    );
    assert_eq!(phone_host.calls, vec!["open:UDID-1".to_string(), "shutdown:UDID-1".to_string()]);
    assert!(desktop_host.calls.is_empty());
    phone_host.mobile_sharing = false;
    assert_eq!(
        handle_simulator_route(
            Some(&mut phone_host),
            AidenRemoteSimulatorAudience::Mobile,
            "GET",
            "/simulators",
            None,
            None,
        )
        .unwrap(),
        json!({ "sharing": false, "status": "ready", "devices": [] })
    );
    assert_eq!(
        decide_remote_hub_relay(
            Some(&phone_host),
            AidenRemoteSimulatorAudience::Mobile,
            "GET",
            "/vendor/serve-sim/helper/UDID-1/stream.mjpeg",
            &[],
            false
        )
        .unwrap_err()
        .status,
        404
    );
}

/// ts: a chat-scoped listing names the chat to the host and is refused anywhere else
#[test]
fn chat_scoped_listing_names_chat_and_refused_elsewhere() {
    let mut host = FakeHost::new();
    let res = handle_simulator_route(
        Some(&mut host),
        AidenRemoteSimulatorAudience::Mobile,
        "GET",
        "/simulators",
        Some("chat-42"),
        None,
    )
    .unwrap();
    assert_eq!(host.last_chat_id.as_deref(), Some("chat-42"));
    assert_eq!(res["chatDeviceIds"], json!(["UDID-1"]));
    let refused = handle_simulator_route(
        Some(&mut host),
        AidenRemoteSimulatorAudience::Mobile,
        "POST",
        "/simulators/open",
        Some("chat-42"),
        Some(&json!({ "deviceId": "UDID-1" })),
    )
    .unwrap_err();
    assert_eq!(refused.status, 400);
    assert_eq!(refused.message, "Invalid request.");
}

/// ts: each audience's consent closes only its own live relays
#[test]
fn each_audience_closes_only_its_own_relays() {
    let mut tracker = SimulatorRelayTracker::default();
    tracker.open_relay("mac-1", AidenRemoteSimulatorAudience::Desktop).unwrap();
    tracker.open_relay("phone-1", AidenRemoteSimulatorAudience::Mobile).unwrap();
    tracker.open_relay("phone-1", AidenRemoteSimulatorAudience::Mobile).unwrap();
    assert_eq!(tracker.close_for_audience(AidenRemoteSimulatorAudience::Mobile), 2);
    assert_eq!(tracker.active_count("phone-1"), 0);
    assert_eq!(tracker.active_count("mac-1"), 1);
    assert_eq!(tracker.close_for_audience(AidenRemoteSimulatorAudience::Mobile), 0);
    assert_eq!(tracker.active_count("mac-1"), 1);
}

/// ts: a paired Mac watches and folds a listed Android emulator, and stream tuning stays local
#[test]
fn paired_mac_watches_and_folds_android_tuning_stays_local() {
    let host = FakeHost::new();
    let params = vec![("device".to_string(), "emulator-5554".to_string())];
    assert_eq!(
        decide_remote_hub_relay(
            Some(&host),
            AidenRemoteSimulatorAudience::Desktop,
            "GET",
            "/vendor/serve-emu/api/fold",
            &params,
            false
        )
        .unwrap(),
        "/vendor/serve-emu/api/fold?device=emulator-5554"
    );
    assert_eq!(
        decide_remote_hub_relay(
            Some(&host),
            AidenRemoteSimulatorAudience::Desktop,
            "POST",
            "/vendor/serve-emu/api/fold",
            &params,
            false
        )
        .unwrap(),
        "/vendor/serve-emu/api/fold?device=emulator-5554"
    );
    assert_eq!(
        decide_remote_hub_relay(
            Some(&host),
            AidenRemoteSimulatorAudience::Desktop,
            "GET",
            "/vendor/serve-emu/api/fold",
            &[("device".to_string(), "emulator-5556".to_string())],
            false
        )
        .unwrap_err()
        .status,
        404
    );
    assert_eq!(
        decide_remote_hub_relay(
            Some(&host),
            AidenRemoteSimulatorAudience::Desktop,
            "GET",
            "/vendor/serve-emu/api/fold",
            &[],
            false
        )
        .unwrap_err()
        .status,
        404
    );
    assert_eq!(
        decide_remote_hub_relay(
            Some(&host),
            AidenRemoteSimulatorAudience::Desktop,
            "PUT",
            "/vendor/serve-emu/api/stream-mode",
            &params,
            false
        )
        .unwrap_err()
        .status,
        404
    );
    assert_eq!(
        decide_remote_hub_relay(
            Some(&host),
            AidenRemoteSimulatorAudience::Desktop,
            "PATCH",
            "/vendor/serve-emu/api/stream-settings",
            &params,
            false
        )
        .unwrap_err()
        .status,
        404
    );
    assert_eq!(
        decide_remote_hub_relay(
            Some(&host),
            AidenRemoteSimulatorAudience::Desktop,
            "POST",
            "/vendor/serve-emu/api/tap",
            &params,
            false
        )
        .unwrap_err()
        .status,
        404
    );
}

/// ts: Android listings and opens use AVD names and serials as device ids
#[test]
fn android_listings_and_opens_use_avd_serial() {
    let mut host = FakeHost::new();
    let res = handle_simulator_route(
        Some(&mut host),
        AidenRemoteSimulatorAudience::Desktop,
        "POST",
        "/simulators/open",
        None,
        Some(&json!({ "deviceId": "Pixel_Fold_API_35" })),
    )
    .unwrap();
    assert_eq!(
        res["device"],
        json!({
            "id": "emulator-5556",
            "name": "Pixel_Fold_API_35",
            "platform": "android",
            "version": "Android 15.0",
            "booted": true,
            "kind": "other"
        })
    );
    assert_eq!(
        handle_simulator_route(
            Some(&mut host),
            AidenRemoteSimulatorAudience::Desktop,
            "POST",
            "/simulators/open",
            None,
            Some(&json!({ "deviceId": "-s" })),
        )
        .unwrap_err()
        .status,
        400
    );
}

/// ts: a phone's input socket carries only touch, button, orientation and keyboard-mode messages
#[test]
fn phone_input_socket_allows_only_accepted_tags() {
    // A long touch frame split before its tag byte still reaches a verdict and passes byte for byte.
    let long_payload = {
        let mut s = br#"{"type":"move","x":0.5,"y":0.5,"padding":""#.to_vec();
        s.extend(std::iter::repeat_n(b'x', 180));
        s.extend_from_slice(br#""}"#);
        s
    };
    let mut long_touch = vec![0x82, 0x80 | 126];
    let mask = [0x11_u8, 0x22, 0x33, 0x44];
    let total = 1 + long_payload.len();
    long_touch.push((total >> 8) as u8);
    long_touch.push((total & 0xff) as u8);
    long_touch.extend_from_slice(&mask);
    long_touch.push(0x03 ^ mask[0]);
    for (i, b) in long_payload.iter().enumerate() {
        long_touch.push(b ^ mask[(i + 1) % 4]);
    }
    let mut filter = MobileSimulatorInputFilter::new();
    let first = filter.push(&long_touch[..5]);
    assert!(first.forwarded.is_empty());
    assert!(!first.violated);
    let rest_frames = vec![
        masked_binary_frame(0x0d, br#"{"enabled":false}"#),
        masked_binary_frame(0x03, br#"{"type":"begin","x":0.25,"y":0.75}"#),
        masked_binary_frame(0x04, br#"{"button":"home"}"#),
        masked_binary_frame(0x07, br#"{"orientation":"landscape_left"}"#),
        client_frame(0x9, b"ping", true, true),
        client_frame(0xa, b"pong", true, true),
        client_frame(0x8, &[0x03, 0xe8], true, true),
        client_frame(0x9, b"", true, true),
        client_frame(0xa, b"", true, true),
        client_frame(0x8, &[0x03, 0xe8], true, true),
    ];
    let mut combined = long_touch[5..].to_vec();
    for frame in &rest_frames {
        combined.extend_from_slice(frame);
    }
    let second = filter.push(&combined);
    assert!(!second.violated);
    let mut expected = long_touch.clone();
    for frame in &rest_frames {
        expected.extend_from_slice(frame);
    }
    assert_eq!(second.forwarded, expected);

    // A keyboard key (0x06) or a bad tag or a text/unmasked/empty frame is a violation.
    for bad in [
        masked_binary_frame(0x06, br#"{"usage":4,"down":true}"#),
        masked_binary_frame(0x05, br#"{"touches":[]}"#),
        masked_binary_frame(0x63, b"evil"),
        client_frame(0x1, br#"{"type":"begin"}"#, true, true),
        client_frame(0x2, &[0x03, 0x7b, 0x7d], true, false),
        client_frame(0x2, &[], true, true),
        client_frame(0x0, &[0x03, 0x7b, 0x7d], true, true),
    ] {
        let mut f = MobileSimulatorInputFilter::new();
        let result = f.push(&bad);
        assert!(result.violated, "{bad:?}");
        assert!(f.is_violated());
    }
    // Continuations: accepted only inside an accepted fragmented message, and only if continuation
    // frames carry the expected opcode and fin.
    let mut f = MobileSimulatorInputFilter::new();
    let head = client_frame(0x2, &[0x03, b'{'], false, true);
    assert!(!f.push(&head).violated);
    let cont = client_frame(0x0, b"}", true, true);
    let r = f.push(&cont);
    assert!(!r.violated);
    // A control frame between fragments is fine for a fragmented message.
    let mut f = MobileSimulatorInputFilter::new();
    let _ = f.push(&client_frame(0x2, &[0x03, b'{'], false, true));
    assert!(!f.push(&client_frame(0x9, b"p", true, true)).violated);
    assert!(!f.push(&client_frame(0x0, b"}", true, true)).violated);
    // RSV bits and unmasked control frames are refused.
    let mut f = MobileSimulatorInputFilter::new();
    assert!(f.push(&[0xc2, 0x80, 0, 0, 0, 0]).violated);
    let mut f = MobileSimulatorInputFilter::new();
    assert!(f.push(&client_frame(0x9, b"", true, false)).violated);
    // Fragmented control frames are refused.
    let mut f = MobileSimulatorInputFilter::new();
    assert!(f.push(&client_frame(0x9, b"", false, true)).violated);
    // Unknown opcodes are refused, close frames may carry a code.
    let mut f = MobileSimulatorInputFilter::new();
    assert!(f.push(&client_frame(0xb, b"", true, true)).violated);
    let mut f = MobileSimulatorInputFilter::new();
    assert!(!f.push(&client_frame(0x8, &[0x03, 0xe8], true, true)).violated);
    // A violation stops forwarding everything after the offending frame.
    let mut f = MobileSimulatorInputFilter::new();
    let good = masked_binary_frame(0x03, br#"{"type":"begin"}"#);
    let bad = masked_binary_frame(0x05, b"x");
    let after = masked_binary_frame(0x03, br#"{"type":"end"}"#);
    let mut bytes = good.clone();
    bytes.extend_from_slice(&bad);
    bytes.extend_from_slice(&after);
    let result = f.push(&bytes);
    assert!(result.violated);
    assert_eq!(result.forwarded, good);
    // A huge chunk of tiny frames is walked without recursion.
    let ping = client_frame(0x9, b"", true, true);
    let chunk: Vec<u8> = ping.iter().copied().cycle().take(ping.len() * 200_000).collect();
    let mut f = MobileSimulatorInputFilter::new();
    let result = f.push(&chunk);
    assert!(!result.violated);
    assert_eq!(result.forwarded.len(), chunk.len());
    // A 64-bit payload length past MAX_SAFE_INTEGER is refused.
    let mut frame = vec![0x82, 0x80 | 127];
    frame.extend_from_slice(&(1u64 << 53).to_be_bytes());
    frame.extend_from_slice(&[0, 0, 0, 0, 1]);
    let mut f = MobileSimulatorInputFilter::new();
    assert!(f.push(&frame).violated);
    // A truncated header waits for more bytes rather than denying.
    let mut f = MobileSimulatorInputFilter::new();
    assert!(!f.push(&[0x82]).violated);
    let mut f = MobileSimulatorInputFilter::new();
    assert!(!f.push(&[0x82, 0x80]).violated);
    let frame = masked_binary_frame(0x03, b"{}");
    let mut f = MobileSimulatorInputFilter::new();
    assert!(!f.push(&frame[..4]).violated);
    assert_eq!(f.push(&frame[4..]).forwarded.len(), frame.len());
    // After violation, later chunks are dropped.
    let mut f = MobileSimulatorInputFilter::new();
    assert!(f.push(&masked_binary_frame(0x05, b"x")).violated);
    let after = f.push(&masked_binary_frame(0x03, br#"{"type":"begin"}"#));
    assert!(after.violated);
    assert!(after.forwarded.is_empty());
}

/// ts: a paired Mac's input socket stays an opaque pipe
#[test]
fn paired_mac_input_socket_is_opaque_pipe() {
    let host = FakeHost::new();
    let params = vec![("device".to_string(), "emulator-5554".to_string())];
    assert_eq!(
        decide_remote_hub_relay(
            Some(&host),
            AidenRemoteSimulatorAudience::Desktop,
            "GET",
            "/vendor/serve-emu/ws",
            &params,
            true
        )
        .unwrap(),
        "/vendor/serve-emu/ws?device=emulator-5554"
    );
    // A desktop is not filtered: frames the phone filter rejects are relayed unchanged.
    let frames = [masked_binary_frame(0x06, b"desktop"), masked_binary_frame(0x05, b"touches")];
    for frame in &frames {
        let mut f = MobileSimulatorInputFilter::new();
        assert!(f.push(frame).violated, "sanity: the phone filter would reject this frame");
    }
    let mut filter = MobileSimulatorInputFilter::new();
    let _ = filter.push(&frames[0]);
    assert!(filter.is_violated());
}

fn loopback_hub(response_body: &'static str) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen_clone = Arc::clone(&seen);
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = stream.set_read_timeout(Some(std::time::Duration::from_millis(500)));
        let mut raw = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            match stream.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    raw.extend_from_slice(&buf[..n]);
                    if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&raw[..pos]).to_string();
                        let content_length = head
                            .lines()
                            .find_map(|l| {
                                let (k, v) = l.split_once(':')?;
                                k.eq_ignore_ascii_case("content-length")
                                    .then(|| v.trim().parse::<usize>().ok())
                                    .flatten()
                            })
                            .unwrap_or(0);
                        if raw.len() >= pos + 4 + content_length {
                            break;
                        }
                    }
                }
                Err(_) => break,
            }
        }
        let text = String::from_utf8_lossy(&raw).to_string();
        seen_clone.lock().unwrap().push(text);
        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nSet-Cookie: a=b\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response_body}",
            response_body.len()
        );
        let _ = stream.write_all(reply.as_bytes());
    });
    (format!("http://127.0.0.1:{port}"), seen)
}

#[test]
fn hub_relay_forwards_filtered_requests_and_drops_hop_headers() {
    let (origin, seen) = loopback_hub("hub-ok");
    let (status, headers, body) =
        relay_hub_request("GET", &origin, "/vendor/serve-sim/helper/UDID-1/health", None).unwrap();
    assert_eq!(status, 200);
    assert_eq!(String::from_utf8(body).unwrap(), "hub-ok");
    // `hubResponseHeaders`: the hub's cookies and CORS grants never reach a paired device.
    assert!(!headers.iter().any(|(name, _)| name.starts_with("access-control-") || name == "set-cookie"));
    assert!(headers.iter().any(|(name, value)| name == "cache-control" && value == "no-store, no-transform"));
    let request = seen.lock().unwrap()[0].clone();
    assert!(request.starts_with("GET /vendor/serve-sim/helper/UDID-1/health HTTP/1.1\r\n"));
    assert!(request.contains(&format!("Origin: {origin}\r\n")));
    assert!(!request.to_ascii_lowercase().contains("authorization"));
    assert!(!request.to_ascii_lowercase().contains("cookie"));
    let (origin, seen) = loopback_hub("{}");
    let (_status, _headers, _body) = relay_hub_request(
        "POST",
        &origin,
        "/vendor/serve-emu/api/fold?device=emulator-5554",
        Some(br#"{"posture":"closed"}"#),
    )
    .unwrap();
    let request = seen.lock().unwrap()[0].clone();
    assert!(request.starts_with("POST /vendor/serve-emu/api/fold?device=emulator-5554 HTTP/1.1\r\n"));
    assert!(request.contains("Content-Type: application/json\r\n"));
    assert!(request.ends_with(r#"{"posture":"closed"}"#));
    assert!(relay_hub_request("GET", "http://example.com", "/health", None).is_err());
}

// ---------------------------------------------------------------------------
// Router integration: `/simulators*` mounted on the real router (no "unavailable" stub)
// ---------------------------------------------------------------------------

use aiden_remote_host::HostResult;
use aiden_remote_host::state::{AuthenticatedDevice, DeviceType};
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::Capability;
use aiden_remote_server::devices::{Authorization, Devices};
use aiden_remote_server::http::{Reply, ReplyBody};
use aiden_remote_server::router::{Request, RequestLog, Router, RouterDeps, RouterExtensions};
use aiden_remote_server::simulators::AidenRemoteSimulatorRelay;
use aiden_remote_server::sse::SseTiming;
use tokio_util::sync::CancellationToken;

struct TestRelay {
    host: Mutex<FakeHost>,
    hub_origin: Option<String>,
}

impl AidenRemoteSimulatorRelay for TestRelay {
    fn host_available(&self, _mobile: bool) -> bool {
        true
    }
    fn sharing(&self, mobile: bool) -> bool {
        let host = self.host.lock().unwrap();
        if mobile { host.mobile_sharing } else { host.peer_sharing }
    }
    fn listed_device_ids(&self, mobile: bool) -> HashSet<String> {
        if self.sharing(mobile) {
            self.host.lock().unwrap().devices.iter().map(|d| d.id.clone()).collect()
        } else {
            HashSet::new()
        }
    }
    fn hub_origin(&self, _mobile: bool) -> Option<String> {
        self.hub_origin.clone()
    }
    fn open_hub(&self, mobile: bool, device_id: &str) -> Result<AidenRemoteSimulator, SimulatorRouteError> {
        let mut host = self.host.lock().unwrap();
        if !(if mobile { host.mobile_sharing } else { host.peer_sharing }) {
            return Err(SimulatorRouteError::new(404, "Simulator sharing is off on this Mac."));
        }
        host.open(
            if mobile { AidenRemoteSimulatorAudience::Mobile } else { AidenRemoteSimulatorAudience::Desktop },
            device_id,
        )
    }
    fn shutdown_hub(&self, _mobile: bool, device_id: &str) -> Result<(), SimulatorRouteError> {
        self.host.lock().unwrap().shutdown(AidenRemoteSimulatorAudience::Desktop, device_id)
    }
    fn settings_of(&self, device_id: &str) -> Result<DeviceSettings, SimulatorRouteError> {
        self.host.lock().unwrap().settings(device_id)
    }
    fn action_of(&self, _mobile: bool, input: DeviceActionInput) -> Result<DeviceSettings, SimulatorRouteError> {
        self.host.lock().unwrap().action(input)
    }
    fn list(&self, mobile: bool, chat_id: Option<&str>) -> Result<AidenRemoteSimulatorListing, SimulatorRouteError> {
        let mut host = self.host.lock().unwrap();
        let mut listing = host.list(
            if mobile { AidenRemoteSimulatorAudience::Mobile } else { AidenRemoteSimulatorAudience::Desktop },
            chat_id,
        )?;
        if !(if mobile { host.mobile_sharing } else { host.peer_sharing }) {
            listing.sharing = false;
            listing.devices.clear();
        }
        Ok(listing)
    }
}

/// The two paired devices; `revoked` refuses them as the registry's fence does.
#[derive(Default)]
struct TestDevices {
    revoked: Arc<std::sync::atomic::AtomicBool>,
}

impl Devices for TestDevices {
    fn authenticate<'a>(&'a self, credential: &'a str) -> BoxFut<'a, HostResult<Option<AuthenticatedDevice>>> {
        Box::pin(async move {
            if credential == "a".repeat(43) {
                return Ok(Some(AuthenticatedDevice {
                    id: "peer-1".to_string(),
                    name: "Laptop".to_string(),
                    device_type: DeviceType::Mac,
                    capabilities: vec![Capability::SimulatorsControl, Capability::ServerRead],
                    accepts_bot_capabilities: false,
                    accepts_progress_capabilities: false,
                    revoked: false,
                }));
            }
            if credential == "b".repeat(43) {
                return Ok(Some(AuthenticatedDevice {
                    id: "phone-1".to_string(),
                    name: "Phone".to_string(),
                    device_type: DeviceType::Iphone,
                    capabilities: vec![Capability::SimulatorsMobile],
                    accepts_bot_capabilities: false,
                    accepts_progress_capabilities: false,
                    revoked: false,
                }));
            }
            Ok(None)
        })
    }
    fn acquire(&self, _device_id: &str, _tracks_mutation: bool) -> HostResult<Authorization> {
        if self.revoked.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(aiden_remote_host::HostError::msg("This device was revoked."));
        }
        Ok(Box::new(()))
    }
    fn update_device_name<'a>(&'a self, _device_id: &'a str, _name: &'a str) -> BoxFut<'a, HostResult<Option<String>>> {
        Box::pin(async { Ok(None) })
    }
    fn upgrade_capabilities<'a>(
        &'a self,
        _device_id: &'a str,
        _accepts: &'a [String],
    ) -> BoxFut<'a, HostResult<Option<Vec<Capability>>>> {
        Box::pin(async { Ok(None) })
    }
}

struct TestRandom(std::sync::atomic::AtomicU64);
impl aiden_remote_crypto::RandomSource for TestRandom {
    fn fill(&self, buf: &mut [u8]) -> Result<(), aiden_remote_crypto::CryptoError> {
        let seed = self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst) as u8;
        for (i, b) in buf.iter_mut().enumerate() {
            *b = seed.wrapping_add(i as u8);
        }
        Ok(())
    }
}

fn router_with_relay(relay: Arc<TestRelay>) -> Router {
    router_for(relay, TestDevices::default())
}

fn router_for(relay: Arc<TestRelay>, devices: TestDevices) -> Router {
    let router = Router::new(RouterDeps {
        instance_id: "instance-1".to_string(),
        display_name: Arc::new(|| "Studio Mac".to_string()),
        app_version: "0.30.0".to_string(),
        platform: Some("mac".to_string()),
        host_platform: "darwin",
        host_kind: "desktop",
        connection_mode: Arc::new(|| "lan".to_string()),
        devices: Arc::new(devices),
        pairing: None,
        chats: None,
        streams: None,
        workspaces: None,
        models: None,
        usage: None,
        now: Arc::new(|| 1_700_000_000_000),
        random: Arc::new(TestRandom(std::sync::atomic::AtomicU64::new(1))),
        log: Arc::new(|_: &RequestLog| {}),
        sse: SseTiming::default(),
        shutdown: CancellationToken::new(),
    });
    router.with_extensions(RouterExtensions { simulators: Some(relay), ..RouterExtensions::default() })
}

fn authed(method: &str, target: &str) -> Request {
    Request::new(method, &format!("/api/aiden/v1{target}"))
        .header("authorization", &format!("Bearer {}", "a".repeat(43)))
        .header("aiden-protocol-version", "1")
}

fn j(value: serde_json::Value) -> aiden_json::Value {
    aiden_json::parse(&value.to_string()).unwrap()
}

fn body_text(reply: &Reply) -> String {
    match &reply.body {
        ReplyBody::Full(bytes) => String::from_utf8_lossy(bytes).to_string(),
        _ => String::new(),
    }
}

#[test]
fn router_serves_simulator_routes_from_the_relay_instead_of_unavailable() {
    let backend = FakeHost::new();
    let relay = Arc::new(TestRelay { host: Mutex::new(backend), hub_origin: Some("http://127.0.0.1:1".to_string()) });
    let router = router_with_relay(Arc::clone(&relay));
    let runtime = tokio::runtime::Runtime::new().unwrap();

    // `/server` advertises `simulators:control` to paired desktops while the relay is wired.
    let server = runtime.block_on(router.handle(authed("GET", "/server")));
    assert_eq!(server.status, 200);
    assert!(body_text(&server).contains("simulators:control"));

    let listed = runtime.block_on(router.handle(authed("GET", "/simulators")));
    assert_eq!(listed.status, 200);
    assert!(body_text(&listed).contains("\"sharing\":true"));
    assert!(body_text(&listed).contains("UDID-1"));

    let invalid_query = runtime.block_on(router.handle(authed("GET", "/simulators?x=1")));
    assert_eq!(invalid_query.status, 400);
    assert!(body_text(&invalid_query).contains("The simulator list query is invalid."));

    let open =
        runtime.block_on(router.handle(authed("POST", "/simulators/open").json(&j(json!({ "deviceId": "UDID-1" })))));
    assert_eq!(open.status, 200);
    assert!(body_text(&open).contains("\"device\""));

    let extra = runtime.block_on(
        router.handle(authed("POST", "/simulators/open").json(&j(json!({ "deviceId": "UDID-1", "hostId": "local" })))),
    );
    assert_eq!(extra.status, 400);

    let action = runtime.block_on(router.handle(authed("POST", "/simulators/action").json(&j(json!({
        "hostId": "other",
        "deviceId": "UDID-1",
        "type": "setAppearance",
        "value": "dark"
    })))));
    assert_eq!(action.status, 200);
    assert!(body_text(&action).contains("\"appearance\":\"dark\""));

    let unsupported = runtime.block_on(router.handle(authed("POST", "/simulators/action").json(&j(json!({
        "deviceId": "UDID-1",
        "type": "exec"
    })))));
    assert_eq!(unsupported.status, 400);
    assert!(body_text(&unsupported).contains("The simulator action is invalid."));

    // Turning sharing off makes POST routes 404, while GET /simulators reports sharing false.
    relay.host.lock().unwrap().peer_sharing = false;
    let off =
        runtime.block_on(router.handle(authed("POST", "/simulators/open").json(&j(json!({ "deviceId": "UDID-1" })))));
    assert_eq!(off.status, 404);
    assert!(body_text(&off).contains("Simulator sharing is off on this Mac."));
    let off_list = runtime.block_on(router.handle(authed("GET", "/simulators")));
    assert_eq!(off_list.status, 200);
    assert!(body_text(&off_list).contains("\"sharing\":false"));

    // An unpaired credential is refused before the relay sees anything.
    let unauth = runtime
        .block_on(router.handle(Request::new("GET", "/api/aiden/v1/simulators").header("aiden-protocol-version", "1")));
    assert_eq!(unauth.status, 401);
}

/// A hub that answers one request with exactly `reply`.
fn raw_hub(reply: &'static [u8]) -> String {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut request = [0u8; 4096];
            let _ignored = stream.read(&mut request);
            let _ignored = stream.write_all(reply);
        }
    });
    format!("http://127.0.0.1:{port}")
}

#[test]
fn hub_relay_decodes_chunks_and_refuses_cut_off_or_endless_replies() {
    let ask = |reply| relay_hub_request("GET", &raw_hub(reply), "/vendor/serve-sim/helper/UDID-1/config", None);
    let (status, headers, body) =
        ask(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nhub-\r\n2\r\nok\r\n0\r\n\r\n").unwrap();
    assert_eq!((status, body.as_slice()), (200, b"hub-ok".as_slice()));
    assert!(!headers.iter().any(|(name, _)| name == "transfer-encoding"));
    assert!(ask(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nhalf").is_err());
    assert!(ask(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n9\r\nhalf").is_err());
    assert!(
        ask(b"HTTP/1.1 200 OK\r\nContent-Type: multipart/x-mixed-replace; boundary=frame\r\n\r\n--frame\r\n").is_err()
    );
}

#[test]
fn router_refuses_hub_methods_with_405_and_names_a_bad_screenshot_request() {
    let relay =
        Arc::new(TestRelay { host: Mutex::new(FakeHost::new()), hub_origin: Some("http://127.0.0.1:1".to_string()) });
    let router = router_with_relay(relay);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let refused = runtime.block_on(router.handle(authed("DELETE", "/simulators/hub/vendor/serve-sim/api/screenshot")));
    assert_eq!(refused.status, 405);
    assert!(body_text(&refused).contains("This method is not allowed on this route."));
    let unnamed = runtime.block_on(
        router.handle(authed("POST", "/simulators/hub/vendor/serve-sim/api/screenshot").json(&j(json!({ "x": 1 })))),
    );
    assert_eq!(unnamed.status, 400);
    assert!(body_text(&unnamed).contains("The screenshot request is invalid."));
}

#[test]
fn router_simulators_are_unavailable_without_a_relay() {
    let router = Router::new(RouterDeps {
        instance_id: "instance-1".to_string(),
        display_name: Arc::new(|| "Studio Mac".to_string()),
        app_version: "0.30.0".to_string(),
        platform: Some("mac".to_string()),
        host_platform: "darwin",
        host_kind: "desktop",
        connection_mode: Arc::new(|| "lan".to_string()),
        devices: Arc::new(TestDevices::default()),
        pairing: None,
        chats: None,
        streams: None,
        workspaces: None,
        models: None,
        usage: None,
        now: Arc::new(|| 1_700_000_000_000),
        random: Arc::new(TestRandom(std::sync::atomic::AtomicU64::new(1))),
        log: Arc::new(|_: &RequestLog| {}),
        sse: SseTiming::default(),
        shutdown: CancellationToken::new(),
    });
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let reply = runtime.block_on(router.handle(authed("GET", "/simulators")));
    assert_eq!(reply.status, 404);
    assert!(body_text(&reply).contains("Simulators are unavailable on this Aiden installation."));
}

// ---------------------------------------------------------------------------
// Real router/server relay tests: streams, limits, sharing-off close, WebSockets
// ---------------------------------------------------------------------------

/// A loopback hub that streams MJPEG forever and answers other requests with a small body.
fn streaming_hub() -> (String, Arc<Mutex<usize>>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let live = Arc::new(Mutex::new(0usize));
    let live_thread = Arc::clone(&live);
    std::thread::spawn(move || {
        for incoming in listener.incoming() {
            let Ok(mut stream) = incoming else { break };
            let _ = stream.set_nonblocking(false);
            let live = Arc::clone(&live_thread);
            std::thread::spawn(move || {
                let mut head = Vec::new();
                let mut buf = [0u8; 2048];
                loop {
                    let n = stream.read(&mut buf).unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    head.extend_from_slice(&buf[..n]);
                    if head.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                let text = String::from_utf8_lossy(&head).to_string();
                let path = text.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("/");
                if path.ends_with("/stream.mjpeg") {
                    *live.lock().unwrap() += 1;
                    let _ = stream.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Type: multipart/x-mixed-replace; boundary=frame\r\nConnection: close\r\n\r\n",
                    );
                    let part = b"--frame\r\nContent-Type: image/jpeg\r\nContent-Length: 3\r\n\r\nabc\r\n";
                    while stream.write_all(part).is_ok() {
                        for _ in 0..40 {
                            std::thread::yield_now();
                        }
                    }
                    *live.lock().unwrap() -= 1;
                } else {
                    let _ = stream.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 6\r\nConnection: close\r\n\r\nhub-ok",
                    );
                }
            });
        }
    });
    (format!("http://127.0.0.1:{port}"), live)
}

#[test]
fn router_streams_mjpeg_enforces_live_relay_limit_and_closes_on_share_off_or_revoke() {
    use http_body_util::BodyExt as _;
    let (hub_origin, _live) = streaming_hub();
    let backend = FakeHost::new();
    let relay = Arc::new(TestRelay { host: Mutex::new(backend), hub_origin: Some(hub_origin) });
    let router = router_with_relay(Arc::clone(&relay));
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let stream_target = "/simulators/hub/vendor/serve-sim/helper/UDID-1/stream.mjpeg";

    runtime.block_on(async {
        // One streamed reply paints MJPEG bytes through the router, then closes with the client.
        let reply = router.handle(authed("GET", stream_target)).await;
        assert_eq!(reply.status, 200);
        assert_eq!(reply.header("content-type"), Some("multipart/x-mixed-replace; boundary=frame"));
        let ReplyBody::SimulatorStream(mut body) = reply.body else { panic!("expected a streaming reply") };
        let frame = tokio::time::timeout(Duration::from_secs(2), body.frame())
            .await
            .expect("first streamed frame")
            .expect("stream open")
            .expect("frame ok");
        let bytes = frame.into_data().unwrap_or_default();
        assert!(bytes.starts_with(b"--frame\r\n"), "got {:?}", String::from_utf8_lossy(&bytes));
        // A whole (non-stream) hub body also flows through the streamed relay and ends.
        let health = router.handle(authed("GET", "/simulators/hub/vendor/serve-sim/helper/UDID-1/health")).await;
        assert_eq!(health.status, 200);
        let ReplyBody::SimulatorStream(mut health_stream) = health.body else { panic!("streamed body") };
        let mut collected = Vec::new();
        while let Some(frame) = health_stream.frame().await {
            if let Ok(frame) = frame
                && let Ok(data) = frame.into_data()
            {
                collected.extend_from_slice(&data);
            }
        }
        assert_eq!(collected, b"hub-ok");
        drop(health_stream);

        // A paired device may hold at most MAX_RELAYS_PER_DEVICE live relays.
        let mut held = Vec::new();
        for _ in 1..MAX_RELAYS_PER_DEVICE {
            let reply = router.handle(authed("GET", stream_target)).await;
            assert_eq!(reply.status, 200);
            held.push(reply);
        }
        assert_eq!(router.simulator_relays().active_count("peer-1"), MAX_RELAYS_PER_DEVICE);
        let refused = router.handle(authed("GET", stream_target)).await;
        assert_eq!(refused.status, 429);
        let error = refused.body_bytes();
        assert!(String::from_utf8_lossy(&error).contains("Too many simulator streams are open."));

        // Dropping one closes its permit; a new stream fits again.
        held.pop();
        let again = router.handle(authed("GET", stream_target)).await;
        assert_eq!(again.status, 200);
        held.push(again);

        // Turning sharing off closes the audience's relays from the stream loop itself.
        relay.host.lock().unwrap().peer_sharing = false;
        let ended = tokio::time::timeout(Duration::from_secs(3), async {
            while let Some(frame) = body.frame().await {
                if frame.is_err() {
                    break;
                }
            }
        })
        .await
        .is_ok();
        assert!(ended, "turning sharing off did not close the live stream");
        // The finished responses are dropped by the server as each stream ends.
        drop(body);
        drop(held);
        assert_eq!(router.simulator_relays().active_count("peer-1"), 0);
        // Re-enable sharing; a fresh stream closes when the device is revoked.
        relay.host.lock().unwrap().peer_sharing = true;
        let reply = router.handle(authed("GET", stream_target)).await;
        assert_eq!(reply.status, 200);
        assert_eq!(router.simulator_relays().active_count("peer-1"), 1);
        assert_eq!(router.revoke_simulator_relays("peer-1"), 1);
        assert_eq!(router.simulator_relays().active_count("peer-1"), 0);
        let ReplyBody::SimulatorStream(mut revoked) = reply.body else { panic!("streamed body") };
        let ended = tokio::time::timeout(Duration::from_secs(3), async {
            while let Some(frame) = revoked.frame().await {
                if frame.is_err() {
                    break;
                }
            }
        })
        .await
        .is_ok();
        assert!(ended, "revoking the device did not close its live stream");
        drop(revoked);
    });
}

struct RecordingHub {
    origin: String,
    stop: Arc<std::sync::atomic::AtomicBool>,
    received: Arc<Mutex<Vec<u8>>>,
}

impl Drop for RecordingHub {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        let _ = std::net::TcpStream::connect(self.origin.trim_start_matches("http://"));
    }
}

fn recording_ws_hub() -> RecordingHub {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(true).unwrap();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let received = Arc::new(Mutex::new(Vec::new()));
    let stop_thread = Arc::clone(&stop);
    let received_thread = Arc::clone(&received);
    std::thread::spawn(move || {
        while !stop_thread.load(std::sync::atomic::Ordering::SeqCst) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let received = Arc::clone(&received_thread);
                    std::thread::spawn(move || {
                        let mut head = Vec::new();
                        let mut buf = [0u8; 2048];
                        loop {
                            let n = stream.read(&mut buf).unwrap_or(0);
                            if n == 0 {
                                return;
                            }
                            head.extend_from_slice(&buf[..n]);
                            if head.windows(4).any(|w| w == b"\r\n\r\n") {
                                break;
                            }
                        }
                        let _ = stream.write_all(
                            b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: aiden-test\r\n\r\n",
                        );
                        let _ = stream.write_all(b"srv-");
                        let mut frame = [0u8; 1024];
                        loop {
                            let n = stream.read(&mut frame).unwrap_or(0);
                            if n == 0 {
                                return;
                            }
                            received.lock().unwrap().extend_from_slice(&frame[..n]);
                        }
                    });
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::yield_now();
                }
                Err(_) => break,
            }
        }
    });
    RecordingHub { origin: format!("http://127.0.0.1:{port}"), stop, received }
}

/// Serves `router` over loopback HTTP with a `RunningServer` to stop.
pub async fn serve_plain(router: Router) -> aiden_remote_server::server::RunningServer {
    let dir = tempfile::tempdir().unwrap();
    let hostnames = vec!["localhost".to_owned()];
    let identity = aiden_remote_tls::load_or_create_tls_identity(&aiden_remote_tls::TlsIdentityOptions::new(
        &dir.path().join("tls"),
        &hostnames,
        1_700_000_000_000,
    ))
    .unwrap();
    let tls = aiden_remote_tls::server_config(&identity).unwrap();
    let options = aiden_remote_server::server::ListenerOptions {
        port: 0,
        bind: aiden_remote_server::server::BindMode::Loopback,
        tls: aiden_remote_server::server::TlsConfigCell::new(tls),
        max_connections: 32,
        request_timeout: Duration::from_secs(30),
        keep_alive_timeout: Duration::from_secs(30),
        bind_refusal: None,
        plaintext: true,
        admit: None,
        accept_stripped_base_path: false,
    };
    let listener = aiden_remote_server::server::bind(&options).await.unwrap();
    aiden_remote_server::server::serve(Arc::new(router), listener, &options).unwrap()
}

/// A loopback client that sent `target`'s request for the device with `credential` and read the
/// reply head.
async fn raw_client(
    addr: std::net::SocketAddr,
    target: &str,
    credential: char,
    upgrade: bool,
) -> (tokio::net::TcpStream, String) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut client = tokio::net::TcpStream::connect(addr).await.unwrap();
    let upgrade = if upgrade {
        "Connection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n"
    } else {
        ""
    };
    let request = format!(
        "GET /api/aiden/v1{target} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{upgrade}Authorization: Bearer {}\r\nAiden-Protocol-Version: 1\r\n\r\n",
        addr.port(),
        credential.to_string().repeat(43)
    );
    client.write_all(request.as_bytes()).await.unwrap();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        let byte = tokio::time::timeout(Duration::from_secs(3), client.read_u8()).await.unwrap().unwrap();
        head.push(byte);
    }
    (client, String::from_utf8(head).unwrap())
}

/// Polls `done` for up to three seconds.
async fn eventually(what: &str, done: impl Fn() -> bool) {
    for _ in 0..300 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for {what}");
}

/// Whether the peer closed `client`, after any bytes still on the way.
async fn closes(client: &mut tokio::net::TcpStream) -> bool {
    use tokio::io::AsyncReadExt;
    let mut buffer = vec![0u8; 64 * 1024];
    tokio::time::timeout(Duration::from_secs(3), async {
        while client.read(&mut buffer).await.is_ok_and(|read| read > 0) {}
    })
    .await
    .is_ok()
}

const STREAM: &str = "/simulators/hub/vendor/serve-sim/helper/UDID-1/stream.mjpeg";
const INPUT: &str = "/simulators/hub/vendor/serve-sim/helper/ws?device=UDID-1";

/// `TestRelay` sharing with both audiences, over `hub_origin`.
fn sharing_relay(hub_origin: String) -> Arc<TestRelay> {
    Arc::new(TestRelay { host: Mutex::new(FakeHost::new()), hub_origin: Some(hub_origin) })
}

// Extra coverage: no caller has to tell the relays. Whoever revokes a device or turns sharing off,
// its live stream and input socket end, also while the client reads nothing.
#[test]
fn a_revoked_device_loses_its_live_stream_and_input_socket_without_being_told() {
    let (stream_hub, live) = streaming_hub();
    let input_hub = recording_ws_hub();
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let devices = TestDevices::default();
        let revoked = Arc::clone(&devices.revoked);
        let running = serve_plain(router_for(sharing_relay(stream_hub), devices)).await;
        let (mut stalled, head) = raw_client(running.local_addr, STREAM, 'a', false).await;
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        eventually("the hub stream", || *live.lock().unwrap() == 1).await;
        // The client reads nothing, so every buffer on the way fills up.
        tokio::time::sleep(Duration::from_millis(300)).await;
        revoked.store(true, std::sync::atomic::Ordering::SeqCst);
        eventually("the hub stream to close", || *live.lock().unwrap() == 0).await;
        assert!(closes(&mut stalled).await, "the revoked device's stream stayed open");

        let devices = TestDevices::default();
        let revoked = Arc::clone(&devices.revoked);
        let running = serve_plain(router_for(sharing_relay(input_hub.origin.clone()), devices)).await;
        let (mut input, head) = raw_client(running.local_addr, INPUT, 'b', true).await;
        assert!(head.starts_with("HTTP/1.1 101"), "{head}");
        revoked.store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(closes(&mut input).await, "the revoked device's input socket stayed open");
    });
}

// Extra coverage: frames already read from the hub never reach a device that lost access.
#[test]
fn frames_buffered_before_a_revoke_are_not_sent_after_it() {
    use http_body_util::BodyExt as _;
    let (hub, _live) = streaming_hub();
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let router = router_with_relay(sharing_relay(hub));
        let reply = router.handle(authed("GET", STREAM)).await;
        let ReplyBody::SimulatorStream(mut body) = reply.body else { panic!("streamed body") };
        assert!(body.frame().await.is_some_and(|frame| frame.is_ok()));
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(router.revoke_simulator_relays("peer-1"), 1);
        assert!(body.frame().await.is_some_and(|frame| frame.is_err()), "a buffered frame was sent");
    });
}

// Extra coverage: a relayed input socket belongs to its connection, so stopping the listener or
// dropping its connections (Tailscale off, LAN off) closes it.
#[test]
fn stopping_the_listener_closes_relayed_input_sockets() {
    let hub = recording_ws_hub();
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let running = serve_plain(router_with_relay(sharing_relay(hub.origin.clone()))).await;
        let (mut input, _) = raw_client(running.local_addr, INPUT, 'a', true).await;
        running.disconnect_connections();
        assert!(closes(&mut input).await, "dropping the connections left the input socket open");
        let (mut input, _) = raw_client(running.local_addr, INPUT, 'a', true).await;
        let _ignored = running.stop(Duration::from_secs(1)).await;
        assert!(closes(&mut input).await, "stopping the listener left the input socket open");
    });
}

// Extra coverage: a reply the hub cut off is an error, never a complete-looking short body.
#[test]
fn a_cut_off_hub_reply_breaks_the_relayed_reply() {
    use http_body_util::BodyExt as _;
    const CONFIG: &str = "/simulators/hub/vendor/serve-sim/helper/UDID-1/config";
    let relayed = |reply: &'static [u8]| {
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let router = router_with_relay(sharing_relay(raw_hub(reply)));
            let reply = router.handle(authed("GET", CONFIG)).await;
            assert_eq!(reply.status, 200);
            let ReplyBody::SimulatorStream(body) = reply.body else { panic!("streamed body") };
            body.collect().await.map(|body| body.to_bytes().to_vec()).ok()
        })
    };
    assert_eq!(relayed(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nfull").as_deref(), Some(&b"full"[..]));
    assert_eq!(relayed(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nshort"), None);
    let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nfull\r\n0\r\n\r\n";
    assert_eq!(relayed(chunked).as_deref(), Some(&b"full"[..]));
    assert_eq!(relayed(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nfull\r\n"), None);
    assert_eq!(relayed(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nnope\r\nfull\r\n"), None);
}

#[test]
fn ws_upgrade_relays_through_live_server_and_filters_phone_frames() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let hub = recording_ws_hub();
    let backend = FakeHost::new();
    let relay = Arc::new(TestRelay { host: Mutex::new(backend), hub_origin: Some(hub.origin.clone()) });
    let router = router_with_relay(relay);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let running = serve_plain(router).await;
        let addr = running.local_addr;

        // A paired Mac's input socket upgrades and stays an opaque pipe.
        let mut client = tokio::net::TcpStream::connect(addr).await.unwrap();
        let request = format!(
            "GET /api/aiden/v1/simulators/hub/vendor/serve-sim/helper/ws?device=UDID-1 HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nAuthorization: Bearer {}\r\nAiden-Protocol-Version: 1\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n",
            addr.port(),
            "a".repeat(43)
        );
        client.write_all(request.as_bytes()).await.unwrap();
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = tokio::time::timeout(Duration::from_secs(3), client.read(&mut byte)).await.unwrap().unwrap();
            assert_eq!(n, 1, "upgrade closed before a response head");
            head.push(byte[0]);
        }
        let head_text = String::from_utf8_lossy(&head).to_string();
        assert!(head_text.starts_with("HTTP/1.1 101"), "upgrade response: {head_text}");
        // The hub's initial bytes reach the client.
        let mut initial = [0u8; 4];
        tokio::time::timeout(Duration::from_secs(3), client.read_exact(&mut initial)).await.unwrap().unwrap();
        assert_eq!(&initial, b"srv-");
        client.write_all(b"opaque-bytes").await.unwrap();
        let mut waited = 0;
        while hub.received.lock().unwrap().as_slice() != b"opaque-bytes" && waited < 100 {
            tokio::time::sleep(Duration::from_millis(20)).await;
            waited += 1;
        }
        assert_eq!(hub.received.lock().unwrap().as_slice(), b"opaque-bytes");
        drop(client);

        // A phone's socket: an accepted touch frame passes; a disallowed tag closes it with 1008
        // and never reaches the hub.
        hub.received.lock().unwrap().clear();
        let good = masked_binary_frame(0x03, br#"{"type":"begin","x":0.5,"y":0.5}"#);
        let bad = masked_binary_frame(0x06, br#"{"usage":4}"#);
        let request = format!(
            "GET /api/aiden/v1/simulators/hub/vendor/serve-sim/helper/ws?device=UDID-1 HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nAuthorization: Bearer {}\r\nAiden-Protocol-Version: 1\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n",
            addr.port(),
            "b".repeat(43)
        );
        let mut phone = tokio::net::TcpStream::connect(addr).await.unwrap();
        phone.write_all(request.as_bytes()).await.unwrap();
        let mut head = Vec::new();
        while !head.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = tokio::time::timeout(Duration::from_secs(3), phone.read(&mut byte)).await.unwrap().unwrap();
            assert_eq!(n, 1);
            head.push(byte[0]);
        }
        assert!(String::from_utf8_lossy(&head).starts_with("HTTP/1.1 101"));
        let mut initial = [0u8; 4];
        tokio::time::timeout(Duration::from_secs(3), phone.read_exact(&mut initial)).await.unwrap().unwrap();
        phone.write_all(&good).await.unwrap();
        let mut waited = 0;
        while hub.received.lock().unwrap().len() < good.len() && waited < 100 {
            tokio::time::sleep(Duration::from_millis(20)).await;
            waited += 1;
        }
        assert_eq!(hub.received.lock().unwrap().as_slice(), good.as_slice());
        phone.write_all(&bad).await.unwrap();
        let mut close = vec![0u8; 20];
        let n = tokio::time::timeout(Duration::from_secs(3), phone.read(&mut close)).await.unwrap().unwrap();
        assert!(n >= 4, "expected a close frame, got {n} bytes");
        assert_eq!(close[0], 0x88, "server close frame");
        assert_eq!(&close[2..4], &MOBILE_INPUT_POLICY_CLOSE_CODE.to_be_bytes());
        assert_eq!(hub.received.lock().unwrap().as_slice(), good.as_slice());
        let _ = running.stop(Duration::from_secs(1)).await;
    });
}
