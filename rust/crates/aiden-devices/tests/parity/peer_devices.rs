//! port-of: main/services/devices/peer-devices.test.ts

use aiden_devices::peer_devices::{
    DeviceHubUpstream, DevicePeerHost, PeerDeviceError, PeerDevices, PeerRegistryPort, parse_peer_simulator_listing,
};
use aiden_devices::shared::{DeviceActionInput, DeviceActionKind, DeviceAppearance, DevicePlatform};
use serde_json::{Value, json};

struct FakeRegistry {
    hosts: Vec<DevicePeerHost>,
    requests: Vec<(String, String, String, Option<Value>)>,
    cap_response: Result<Value, PeerDeviceError>,
    sim_response: Result<Value, PeerDeviceError>,
    open_response: Result<Value, PeerDeviceError>,
    settings_response: Result<Value, PeerDeviceError>,
    screenshot_calls: Vec<(String, String)>,
}

impl FakeRegistry {
    fn new() -> Self {
        Self {
            hosts: vec![
                DevicePeerHost { id: "peer-1".to_string(), name: "Studio Mac".to_string(), enabled: true },
                DevicePeerHost { id: "peer-off".to_string(), name: "Disabled Mac".to_string(), enabled: false },
            ],
            requests: Vec::new(),
            cap_response: Ok(json!({ "capabilities": ["simulators:control"] })),
            sim_response: Ok(json!({
                "sharing": true,
                "status": "ready",
                "devices": [{
                    "id": "UDID-1",
                    "name": "iPhone 17",
                    "platform": "ios",
                    "version": "iOS 27.0",
                    "booted": true,
                    "kind": "iphone"
                }]
            })),
            open_response: Ok(json!({
                "device": {
                    "id": "UDID-1",
                    "name": "iPhone 17",
                    "platform": "ios",
                    "version": "iOS 27.0",
                    "booted": true,
                    "kind": "iphone"
                }
            })),
            settings_response: Ok(json!({ "appearance": "dark" })),
            screenshot_calls: Vec::new(),
        }
    }
}

impl PeerRegistryPort for FakeRegistry {
    fn list_hosts(&self) -> Vec<DevicePeerHost> {
        self.hosts.clone()
    }
    fn request(
        &mut self,
        host_id: &str,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value, PeerDeviceError> {
        self.requests.push((host_id.to_string(), method.to_string(), path.to_string(), body));
        match path {
            "/device/capabilities" => self.cap_response.clone(),
            "/simulators" => self.sim_response.clone(),
            "/simulators/open" => self.open_response.clone(),
            "/simulators/shutdown" => Ok(json!({ "ok": true })),
            "/simulators/settings" | "/simulators/action" => self.settings_response.clone(),
            _ => Err(PeerDeviceError::RequestFailed { status: 404, message: "Not found".to_string() }),
        }
    }
    fn relay_target(&self, host_id: &str) -> Option<(String, String)> {
        if host_id == "peer-1" {
            Some(("https://studio.local:9443/api/aiden/v1".to_string(), "secret-token".to_string()))
        } else {
            None
        }
    }
    fn fetch_screenshot(
        &mut self,
        _upstream: &DeviceHubUpstream,
        route: &str,
        method: &str,
        _body: Option<&[u8]>,
    ) -> Result<Vec<u8>, String> {
        self.screenshot_calls.push((method.to_string(), route.to_string()));
        Ok(vec![0x89, 0x50, 0x4e, 0x47])
    }
}

/// ts: listings are parsed fail-closed and hide devices while not sharing
#[test]
fn listings_fail_closed_and_hide_when_not_sharing() {
    let simulator = json!({
        "id": "UDID-1",
        "name": "iPhone 17",
        "platform": "ios",
        "version": "iOS 27.0",
        "booted": false,
        "kind": "iphone"
    });
    let parsed =
        parse_peer_simulator_listing(&json!({ "sharing": true, "status": "ready", "devices": [simulator] })).unwrap();
    assert!(parsed.sharing);
    assert_eq!(parsed.status, aiden_devices::shared::DeviceHostStatus::Ready);
    assert_eq!(parsed.devices.len(), 1);
    assert_eq!(parsed.devices[0].id, "UDID-1");
    assert_eq!(parsed.devices[0].name, "iPhone 17");
    assert_eq!(parsed.devices[0].platform, DevicePlatform::Ios);
    assert_eq!(parsed.devices[0].version, "iOS 27.0");
    assert!(!parsed.devices[0].booted);
    assert_eq!(parsed.devices[0].kind, aiden_devices::shared::DeviceKind::Iphone);
    let avd = parse_peer_simulator_listing(&json!({
        "sharing": true,
        "status": "ready",
        "devices": [{ "id": "Pixel_9_API_35", "name": "Pixel 9", "platform": "android", "version": "Android 15.0", "booted": false, "kind": "other" }]
    }))
    .unwrap();
    assert_eq!(avd.devices[0].id, "Pixel_9_API_35");
    assert_eq!(avd.devices[0].platform, DevicePlatform::Android);
    assert_eq!(avd.devices[0].kind, aiden_devices::shared::DeviceKind::Other);
    let hidden = parse_peer_simulator_listing(&json!({
        "sharing": false,
        "status": "ready",
        "devices": [simulator]
    }))
    .unwrap();
    assert!(!hidden.sharing);
    assert!(hidden.devices.is_empty());
    for invalid in [
        json!(null),
        json!({ "sharing": true, "status": "exploded", "devices": [] }),
        json!({ "sharing": true, "status": "ready", "devices": [{ "id": "../x", "name": "iPhone", "platform": "ios", "version": "iOS 27", "booted": true, "kind": "iphone" }] }),
        json!({ "sharing": true, "status": "ready", "devices": [{ "id": "UDID-1", "name": "iPhone", "platform": "watchos", "version": "iOS 27", "booted": true, "kind": "iphone" }] }),
        json!({ "sharing": true, "status": "ready", "devices": [{ "id": "-s", "name": "iPhone", "platform": "ios", "version": "iOS 27", "booted": true, "kind": "iphone" }] }),
        json!({ "sharing": true, "status": "ready", "devices": (0..257).map(|_| json!({ "id": "UDID-1", "name": "iPhone", "platform": "ios", "version": "iOS 27", "booted": true, "kind": "iphone" })).collect::<Vec<_>>() }),
    ] {
        assert!(parse_peer_simulator_listing(&invalid).is_err(), "{invalid}");
    }
    let truncated = parse_peer_simulator_listing(
        &json!({ "sharing": true, "status": "error", "detail": "x".repeat(900), "devices": [] }),
    )
    .unwrap();
    assert_eq!(truncated.detail.unwrap().chars().count(), 300);
}

/// ts: only enabled paired hosts are offered
#[test]
fn only_enabled_paired_hosts_offered() {
    let peers = PeerDevices::new(FakeRegistry::new());
    let hosts = peers.hosts();
    assert_eq!(hosts.len(), 1);
    assert_eq!(hosts[0].id, "peer-1");
}

/// ts: simulator control is negotiated once per host and a missing feature is not an error
#[test]
fn simulator_control_negotiated_once() {
    let mut peers = PeerDevices::new(FakeRegistry::new());
    assert_eq!(peers.list("peer-1").unwrap().unwrap().devices.len(), 1);
    assert_eq!(peers.list("peer-1").unwrap().unwrap().devices.len(), 1);
    let cap_calls: Vec<_> = peers.registry.requests.iter().filter(|r| r.2 == "/device/capabilities").collect();
    assert_eq!(cap_calls.len(), 1);
    assert_eq!(cap_calls[0].0, "peer-1");
    assert_eq!(cap_calls[0].1, "POST");
    assert_eq!(cap_calls[0].3, Some(json!({ "accepts": ["simulators:control"] })));

    let mut reg_no = FakeRegistry::new();
    reg_no.cap_response = Ok(json!({ "capabilities": [] }));
    let mut peers_no = PeerDevices::new(reg_no);
    assert!(peers_no.list("peer-1").unwrap().is_none());
    let mut reg_old = FakeRegistry::new();
    reg_old.cap_response = Err(PeerDeviceError::RequestFailed { status: 400, message: "old".to_string() });
    let mut peers_old = PeerDevices::new(reg_old);
    assert!(peers_old.list("peer-1").unwrap().is_none());
}

/// ts: a transport failure is not remembered as an answer
#[test]
fn transport_failure_not_remembered() {
    let mut reg = FakeRegistry::new();
    reg.cap_response = Err(PeerDeviceError::Transport("offline".to_string()));
    let mut peers = PeerDevices::new(reg);
    assert!(peers.list("peer-1").is_err());
    peers.registry.cap_response = Ok(json!({ "capabilities": ["simulators:control"] }));
    assert!(peers.list("peer-1").unwrap().is_some());
}

/// ts: a peer that stops offering simulators is renegotiated on the next refresh
#[test]
fn peer_stopping_simulators_renegotiated() {
    let mut peers = PeerDevices::new(FakeRegistry::new());
    assert!(peers.list("peer-1").unwrap().is_some());
    peers.registry.sim_response = Err(PeerDeviceError::RequestFailed { status: 404, message: "disabled".to_string() });
    assert!(peers.list("peer-1").unwrap().is_none());
    peers.registry.sim_response = Ok(json!({ "sharing": true, "status": "ready", "devices": [] }));
    assert!(peers.list("peer-1").unwrap().is_some());
    let cap_calls = peers.registry.requests.iter().filter(|r| r.2 == "/device/capabilities").count();
    assert_eq!(cap_calls, 2);
}

/// ts: a Mac that answered not found is asked again after it upgrades
#[test]
fn not_found_mac_asked_again_after_upgrade() {
    let mut reg = FakeRegistry::new();
    reg.cap_response = Err(PeerDeviceError::RequestFailed { status: 404, message: "old".to_string() });
    let mut peers = PeerDevices::new(reg);
    assert!(peers.list("peer-1").unwrap().is_none());
    peers.registry.cap_response = Ok(json!({ "capabilities": ["simulators:control"] }));
    assert!(peers.list("peer-1").unwrap().is_some());
}

/// ts: controls send only the device id and validate the answer
#[test]
fn controls_send_device_id_and_validate() {
    let mut peers = PeerDevices::new(FakeRegistry::new());
    assert!(peers.open("peer-1", "UDID-1").unwrap().booted);
    peers.shutdown("peer-1", "UDID-1").unwrap();
    let settings = peers.settings("peer-1", "UDID-1").unwrap();
    assert_eq!(settings.appearance, Some(DeviceAppearance::Dark));
    let action = peers
        .action(
            "peer-1",
            &DeviceActionInput {
                host_id: "peer-1".to_string(),
                device_id: "UDID-1".to_string(),
                action: DeviceActionKind::SetAppearance { value: DeviceAppearance::Dark },
            },
        )
        .unwrap();
    assert_eq!(action.appearance, Some(DeviceAppearance::Dark));
    let requests = &peers.registry.requests;
    assert_eq!(
        requests[0],
        (
            "peer-1".to_string(),
            "POST".to_string(),
            "/simulators/open".to_string(),
            Some(json!({ "deviceId": "UDID-1" }))
        )
    );
    assert_eq!(
        requests[1],
        (
            "peer-1".to_string(),
            "POST".to_string(),
            "/simulators/shutdown".to_string(),
            Some(json!({ "deviceId": "UDID-1" }))
        )
    );
    assert_eq!(
        requests[2],
        (
            "peer-1".to_string(),
            "POST".to_string(),
            "/simulators/settings".to_string(),
            Some(json!({ "deviceId": "UDID-1" }))
        )
    );
    assert_eq!(requests[3].2, "/simulators/action");
    let action_body = requests[3].3.as_ref().unwrap();
    assert_eq!(action_body["deviceId"], "UDID-1");
    assert_eq!(action_body["type"], "setAppearance");
    assert_eq!(action_body["value"], "dark");
    assert!(action_body.get("hostId").is_none(), "the host id is never forwarded");
    let mut wrong_reg = FakeRegistry::new();
    wrong_reg.open_response = Ok(
        json!({ "device": { "id": "OTHER-ID", "name": "iPhone 17", "platform": "ios", "version": "iOS 27.0", "booted": true, "kind": "iphone" } }),
    );
    let mut wrong = PeerDevices::new(wrong_reg);
    assert!(wrong.open("peer-1", "UDID-1").is_err());
}

/// ts: the relay upstream carries the paired credential and pinned trust
#[test]
fn relay_upstream_carries_credential() {
    let peers = PeerDevices::new(FakeRegistry::new());
    let up = peers.upstream("peer-1").unwrap();
    assert_eq!(up.origin, "https://studio.local:9443");
    assert_eq!(up.base_path, "/api/aiden/v1/simulators/hub");
    assert_eq!(up.headers.get("authorization").map(String::as_str), Some("Bearer secret-token"));
    assert_eq!(up.headers.get("aiden-protocol-version").map(String::as_str), Some("1"));
}

/// ts: screenshots come from serve-sim for iOS and from serve-emu's GET for Android, over pinned TLS
#[test]
fn screenshots_use_serve_sim_for_ios_and_serve_emu_get_for_android() {
    let mut peers = PeerDevices::new(FakeRegistry::new());
    peers.screenshot("peer-1", "UDID-1", DevicePlatform::Ios).unwrap();
    peers.screenshot("peer-1", "emulator-5554", DevicePlatform::Android).unwrap();
    assert_eq!(
        peers.registry.screenshot_calls,
        vec![
            ("POST".to_string(), "/vendor/serve-sim/api/screenshot".to_string()),
            ("GET".to_string(), "/vendor/serve-emu/api/screenshot?device=emulator-5554".to_string()),
        ]
    );
    assert!(peers.upstream("peer-1").is_some());
    assert!(peers.upstream("peer-off").is_none());
    assert!(
        peers.screenshot("peer-off", "UDID-1", DevicePlatform::Ios).unwrap_err().contains("disabled or unavailable")
    );
}

/// ts: opening a paired Mac's AVD accepts the emulator serial it boots under
#[test]
fn opening_paired_avd_accepts_booted_serial() {
    let mut reg = FakeRegistry::new();
    reg.open_response = Ok(json!({
        "device": {
            "id": "emulator-5554",
            "name": "Pixel_9_API_35",
            "platform": "android",
            "version": "Android 15.0",
            "booted": true,
            "kind": "other"
        }
    }));
    let mut peers = PeerDevices::new(reg);
    let dev = peers.open("peer-1", "Pixel_9_API_35").unwrap();
    assert_eq!(dev.id, "emulator-5554");
    // Any other Android id is not a serial an AVD boots under.
    let mut renamed = FakeRegistry::new();
    renamed.open_response = Ok(json!({
        "device": { "id": "Pixel_Tablet_API_36", "name": "Pixel Tablet", "platform": "android", "version": "Android 16.0", "booted": true, "kind": "other" }
    }));
    let mut renamed = PeerDevices::new(renamed);
    assert!(renamed.open("peer-1", "Pixel_9_API_35").is_err());
    // An iOS simulator must come back under the UDID that was asked for.
    let mut ios = FakeRegistry::new();
    ios.open_response = Ok(json!({
        "device": { "id": "OTHER", "name": "iPhone 17", "platform": "ios", "version": "iOS 27.0", "booted": true, "kind": "iphone" }
    }));
    let mut ios = PeerDevices::new(ios);
    assert!(ios.open("peer-1", "UDID-1").is_err());
}
