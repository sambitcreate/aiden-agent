//! port-of: renderer/shared/devices.test.ts

use aiden_devices::shared::devices::{
    DeviceActionKind, DeviceHostStatus, DeviceKind, DevicePermission, DevicePlatform, DeviceSessionOpenedBy,
    DeviceStreamGrant, DeviceToggle, device_action_supported, parse_device_action_input, parse_device_service_state,
    parse_device_settings, parse_device_stream_grant,
};
use serde_json::{Value, json};

fn token() -> String {
    "A".repeat(43)
}

fn state_json(overrides: Value) -> Value {
    let mut base = json!({
        "hostStatus": "ready",
        "hostStatuses": { "local": { "status": "ready" } },
        "hosts": [{ "id": "local", "kind": "local", "name": "This Mac", "status": "ready" }],
        "consent": { "streaming": true, "agentAccess": false, "peerSharing": false },
        "devices": [
            {
                "hostId": "local",
                "id": "5C1E4B7A-0000-4000-8000-000000000001",
                "name": "iPhone 17 Pro",
                "platform": "ios",
                "version": "iOS 27.0",
                "booted": true,
                "kind": "iphone"
            }
        ],
        "sessions": [
            {
                "chatId": "chat-1",
                "hostId": "local",
                "deviceId": "5C1E4B7A-0000-4000-8000-000000000001",
                "openedBy": "user"
            }
        ],
        "toolVersions": { "hub": "0.12.0", "agent": "0.21.12" }
    });
    if let (Some(b), Some(o)) = (base.as_object_mut(), overrides.as_object()) {
        for (k, v) in o {
            b.insert(k.clone(), v.clone());
        }
    }
    base
}

/// ts: device service state parses a complete snapshot
#[test]
fn device_service_state_parses_complete_snapshot() {
    let parsed = parse_device_service_state(&state_json(json!({
        "unavailableReason": "Install Xcode."
    })))
    .unwrap();
    assert_eq!(parsed.host_status, DeviceHostStatus::Ready);
    assert_eq!(parsed.devices[0].kind, DeviceKind::Iphone);
    assert_eq!(parsed.sessions[0].opened_by, DeviceSessionOpenedBy::User);
    assert_eq!(parsed.unavailable_reason.as_deref(), Some("Install Xcode."));
}

/// ts: device service state fails closed on unknown platforms, statuses, and shapes
#[test]
fn device_service_state_fails_closed() {
    let mut bad_plat = state_json(json!({}));
    bad_plat["devices"][0]["platform"] = json!("watchos");
    assert!(parse_device_service_state(&bad_plat).is_none());

    let mut bad_kind = state_json(json!({}));
    bad_kind["devices"][0]["kind"] = json!("watch");
    assert!(parse_device_service_state(&bad_kind).is_none());

    assert!(parse_device_service_state(&state_json(json!({ "hostStatus": "booting" }))).is_none());
    assert!(
        parse_device_service_state(&state_json(json!({ "hostStatuses": { "local": { "status": "?" } } }))).is_none()
    );
    assert!(parse_device_service_state(&state_json(json!({ "consent": { "streaming": "yes" } }))).is_none());
    assert!(
        parse_device_service_state(&state_json(json!({ "sessions": [{ "chatId": "c", "openedBy": "x" }] }))).is_none()
    );
    assert!(parse_device_service_state(&state_json(json!({ "toolVersions": { "hub": "" } }))).is_none());
    assert!(parse_device_service_state(&state_json(json!({ "unavailableReason": 4 }))).is_none());
    assert!(parse_device_service_state(&Value::Null).is_none());
    assert!(parse_device_service_state(&json!([])).is_none());
}

/// ts: stream grants must be live loopback grants with a 256-bit token
#[test]
fn stream_grants_must_be_live_loopback_grants() {
    let now = 1_000;
    let grant = json!({
        "origin": "http://127.0.0.1:52011",
        "token": token(),
        "expiresAt": now + 60_000
    });
    assert_eq!(
        parse_device_stream_grant(&grant, now),
        Some(DeviceStreamGrant {
            origin: "http://127.0.0.1:52011".to_string(),
            token: token(),
            expires_at: now + 60_000,
        })
    );
    for origin in [
        "http://localhost:52011",
        "https://127.0.0.1:52011",
        "http://127.0.0.1",
        "http://127.0.0.1:0",
        "http://127.0.0.1:99999",
        "http://127.0.0.1:52011/",
        "http://10.0.0.2:52011",
        "http://example.com",
    ] {
        let mut g = grant.clone();
        g["origin"] = json!(origin);
        assert!(parse_device_stream_grant(&g, now).is_none(), "{origin}");
    }
    let mut short = grant.clone();
    short["token"] = json!("A".repeat(42));
    assert!(parse_device_stream_grant(&short, now).is_none());

    let mut padded = grant.clone();
    padded["token"] = json!(format!("{}=", "A".repeat(42)));
    assert!(parse_device_stream_grant(&padded, now).is_none());

    let mut expired = grant.clone();
    expired["expiresAt"] = json!(now);
    assert!(parse_device_stream_grant(&expired, now).is_none());

    let mut nan_exp = grant.clone();
    nan_exp["expiresAt"] = Value::Null;
    assert!(parse_device_stream_grant(&nan_exp, now).is_none());
    assert!(parse_device_stream_grant(&Value::Null, now).is_none());
}

/// ts: device actions parse each supported iOS action
#[test]
fn device_actions_parse_each_supported_ios_action() {
    let valid = vec![
        json!({ "type": "setAppearance", "value": "dark" }),
        json!({ "type": "setTextSize", "value": "extra-large" }),
        json!({ "type": "setToggle", "setting": "increaseContrast", "value": true }),
        json!({ "type": "setToggle", "setting": "voiceOver", "value": false }),
        json!({ "type": "setLiquidGlass", "value": "tinted" }),
        json!({ "type": "setColorFilter", "value": "grayscale" }),
        json!({ "type": "openUrl", "url": "https://example.com/path?q=1" }),
        json!({ "type": "launchApp", "appId": "com.apple.Preferences" }),
        json!({ "type": "terminateApp", "appId": "com.example.App" }),
        json!({ "type": "sendPush", "appId": "com.example.App", "payload": "Hello" }),
        json!({ "type": "sendPush", "appId": "com.example.App", "payload": { "aps": { "alert": "Hi", "badge": 1 } } }),
        json!({ "type": "setPermission", "permission": "notifications", "decision": "grant", "appId": "com.a.b" }),
        json!({ "type": "openUrl", "url": "myapp://route/1" }),
        json!({ "type": "setPermission", "permission": "camera", "decision": "grant", "appId": "com.example.App" }),
        json!({ "type": "setLocation", "latitude": 37.33, "longitude": -122.03 }),
        json!({ "type": "clearLocation" }),
    ];
    for mut action in valid {
        action["hostId"] = json!("local");
        action["deviceId"] = json!("ABCD-1234");
        let parsed = parse_device_action_input(&action).unwrap();
        assert_eq!(serde_json::to_value(&parsed).unwrap(), action);
    }
}

/// ts: device actions fail closed on bad targets, values, URLs, and app ids
#[test]
fn device_actions_fail_closed() {
    let invalid = vec![
        Value::Null,
        json!({ "hostId": "local", "deviceId": "ABCD-1234", "type": "exec", "command": "rm" }),
        json!({ "hostId": "local", "deviceId": "../x", "type": "clearLocation" }),
        json!({ "hostId": "", "deviceId": "ABCD", "type": "clearLocation" }),
        json!({ "hostId": "local", "deviceId": "ABCD-1234", "type": "setAppearance", "value": "sepia" }),
        json!({ "hostId": "local", "deviceId": "ABCD-1234", "type": "setTextSize", "value": "huge" }),
        json!({ "hostId": "local", "deviceId": "ABCD-1234", "type": "setIncreaseContrast", "value": true }),
        json!({ "hostId": "local", "deviceId": "ABCD-1234", "type": "setToggle", "setting": "wifi", "value": true }),
        json!({ "hostId": "local", "deviceId": "ABCD-1234", "type": "setOrientation", "value": "sideways" }),
        json!({ "hostId": "local", "deviceId": "-s", "type": "clearLocation" }),
        json!({ "hostId": "local", "deviceId": ".hidden", "type": "clearLocation" }),
        json!({ "hostId": "local", "deviceId": "ABCD-1234", "type": "launchApp", "appId": "_x.y" }),
        json!({ "hostId": "local", "deviceId": "ABCD-1234", "type": "setToggle", "setting": "reduceMotion", "value": "yes" }),
        json!({ "hostId": "local", "deviceId": "ABCD-1234", "type": "setLiquidGlass", "value": "frosted" }),
        json!({ "hostId": "local", "deviceId": "ABCD-1234", "type": "setColorFilter", "value": "sepia" }),
        json!({ "hostId": "local", "deviceId": "ABCD-1234", "type": "launchApp", "appId": "-all" }),
        json!({ "hostId": "local", "deviceId": "ABCD-1234", "type": "terminateApp", "appId": "com.a.b; rm" }),
        json!({ "hostId": "local", "deviceId": "ABCD-1234", "type": "sendPush", "appId": "com.a.b", "payload": "   " }),
        json!({ "hostId": "local", "deviceId": "ABCD-1234", "type": "sendPush", "appId": "com.a.b", "payload": ["alert"] }),
        json!({ "hostId": "local", "deviceId": "ABCD-1234", "type": "sendPush", "appId": "com.a.b", "payload": { "body": "x".repeat(5000) } }),
        json!({ "hostId": "local", "deviceId": "ABCD-1234", "type": "openUrl", "url": "file:///etc/passwd" }),
        json!({ "hostId": "local", "deviceId": "ABCD-1234", "type": "openUrl", "url": "javascript:alert(1)" }),
        json!({ "hostId": "local", "deviceId": "ABCD-1234", "type": "openUrl", "url": "https://exa mple.com" }),
        json!({ "hostId": "local", "deviceId": "ABCD-1234", "type": "openUrl", "url": "not a url" }),
        json!({ "hostId": "local", "deviceId": "ABCD-1234", "type": "setPermission", "permission": "siri", "decision": "grant", "appId": "com.a.b" }),
        json!({ "hostId": "local", "deviceId": "ABCD-1234", "type": "setPermission", "permission": "camera", "decision": "allow", "appId": "com.a.b" }),
        json!({ "hostId": "local", "deviceId": "ABCD-1234", "type": "setPermission", "permission": "camera", "decision": "grant", "appId": "--all" }),
        json!({ "hostId": "local", "deviceId": "ABCD-1234", "type": "setLocation", "latitude": 91, "longitude": 0 }),
        json!({ "hostId": "local", "deviceId": "ABCD-1234", "type": "setLocation", "latitude": 0, "longitude": null }),
    ];
    for action in invalid {
        assert!(parse_device_action_input(&action).is_none(), "{action}");
    }
}

/// ts: device settings keep known values and reject malformed ones
#[test]
fn device_settings_keep_known_and_reject_malformed() {
    assert_eq!(serde_json::to_value(parse_device_settings(&json!({})).unwrap()).unwrap(), json!({}));
    assert_eq!(
        serde_json::to_value(
            parse_device_settings(&json!({
                "appearance": "light",
                "textSize": "default",
                "increaseContrast": false
            }))
            .unwrap()
        )
        .unwrap(),
        json!({ "appearance": "light", "textSize": "default", "increaseContrast": false })
    );
    assert!(parse_device_settings(&json!({ "appearance": "auto" })).is_none());
    assert!(parse_device_settings(&json!({ "textSize": 3 })).is_none());
    assert_eq!(
        serde_json::to_value(
            parse_device_settings(&json!({
                "reduceMotion": true,
                "voiceOver": false,
                "liquidGlass": "clear",
                "colorFilter": "none"
            }))
            .unwrap()
        )
        .unwrap(),
        json!({ "reduceMotion": true, "voiceOver": false, "liquidGlass": "clear", "colorFilter": "none" })
    );
    assert!(parse_device_settings(&json!({ "showBorders": "on" })).is_none());
    assert!(parse_device_settings(&json!({ "liquidGlass": "frosted" })).is_none());
    assert!(parse_device_settings(&json!({ "colorFilter": "sepia" })).is_none());
    assert!(parse_device_settings(&json!("dark")).is_none());
}

/// ts: the Aiden On The Go sharing consent reads as off when absent and fails closed when malformed
#[test]
fn mobile_sharing_consent_defaults_off_and_fails_closed() {
    assert!(!parse_device_service_state(&state_json(json!({}))).unwrap().consent.mobile_sharing);
    let shared = parse_device_service_state(&state_json(json!({
        "consent": { "streaming": true, "agentAccess": false, "peerSharing": false, "mobileSharing": true }
    })))
    .unwrap();
    assert!(shared.consent.mobile_sharing);
    assert!(!shared.consent.peer_sharing);
    assert!(
        parse_device_service_state(&state_json(json!({
            "consent": { "streaming": true, "agentAccess": false, "peerSharing": false, "mobileSharing": "yes" }
        })))
        .is_none()
    );
}

/// ts: Android emulators and per-platform availability cross the boundary
#[test]
fn android_emulators_and_platform_availability() {
    let emulator = json!({
        "hostId": "local",
        "id": "emulator-5554",
        "name": "Pixel_9_API_35",
        "platform": "android",
        "version": "Android 15.0",
        "booted": true,
        "kind": "other"
    });
    let mut avd = emulator.clone();
    avd["id"] = json!("Pixel_Fold_API_35");
    avd["name"] = json!("Pixel_Fold_API_35");
    avd["booted"] = json!(false);
    let platforms = json!([
        { "platform": "ios", "available": true },
        { "platform": "android", "available": false, "reason": "Android SDK not found." }
    ]);
    let parsed = parse_device_service_state(&state_json(json!({
        "devices": [emulator, avd],
        "hosts": [{ "id": "local", "kind": "local", "name": "This Mac", "status": "ready", "platforms": platforms }]
    })))
    .unwrap();
    let pairs: Vec<(&str, DevicePlatform)> = parsed.devices.iter().map(|d| (d.id.as_str(), d.platform)).collect();
    assert_eq!(
        pairs,
        vec![("emulator-5554", DevicePlatform::Android), ("Pixel_Fold_API_35", DevicePlatform::Android),]
    );
    assert_eq!(serde_json::to_value(parsed.hosts[0].platforms.as_ref().unwrap()).unwrap(), platforms);
    assert!(
        parse_device_service_state(&state_json(json!({
            "hosts": [{ "id": "local", "kind": "local", "name": "This Mac", "status": "ready", "platforms": [{ "platform": "web", "available": true }] }]
        })))
        .is_none()
    );
    assert!(
        parse_device_service_state(&state_json(json!({
            "hosts": [{ "id": "local", "kind": "local", "name": "This Mac", "status": "ready", "platforms": [{ "platform": "ios", "available": "yes" }] }]
        })))
        .is_none()
    );
    assert!(
        parse_device_service_state(&state_json(json!({
            "hosts": [{ "id": "local", "kind": "local", "name": "This Mac", "status": "ready", "platforms": {} }]
        })))
        .is_none()
    );
}

/// ts: Android actions parse with AVD names, serials, and package names
#[test]
fn android_actions_parse_with_avds_serials_and_packages() {
    for mut action in [
        json!({ "type": "setOrientation", "value": "landscape_left" }),
        json!({ "type": "setToggle", "setting": "networkEnabled", "value": false }),
        json!({ "type": "launchApp", "appId": "com.example.my_app" }),
    ] {
        action["hostId"] = json!("local");
        action["deviceId"] = json!("emulator-5554");
        let parsed = parse_device_action_input(&action).unwrap();
        assert_eq!(serde_json::to_value(&parsed).unwrap(), action);
    }
    let avd_action = parse_device_action_input(&json!({
        "hostId": "local",
        "deviceId": "Pixel_9_API_35.1",
        "type": "clearLocation"
    }))
    .unwrap();
    assert_eq!(avd_action.device_id, "Pixel_9_API_35.1");
    assert_eq!(avd_action.action, DeviceActionKind::ClearLocation);
}

/// ts: each platform offers only the actions it can run
#[test]
fn each_platform_offers_only_supported_actions() {
    assert!(device_action_supported(DevicePlatform::Android, "setOrientation", None, None));
    assert!(!device_action_supported(DevicePlatform::Ios, "setOrientation", None, None));
    assert!(!device_action_supported(DevicePlatform::Android, "sendPush", None, None));
    assert!(!device_action_supported(DevicePlatform::Android, "setLiquidGlass", None, None));
    assert!(device_action_supported(DevicePlatform::Android, "setToggle", Some(DeviceToggle::NetworkEnabled), None));
    assert!(!device_action_supported(DevicePlatform::Android, "setToggle", Some(DeviceToggle::VoiceOver), None));
    assert!(!device_action_supported(DevicePlatform::Ios, "setToggle", Some(DeviceToggle::NetworkEnabled), None));
    assert!(device_action_supported(DevicePlatform::Android, "setPermission", None, Some(DevicePermission::Camera)));
    assert!(!device_action_supported(DevicePlatform::Android, "setPermission", None, Some(DevicePermission::Faceid)));
    assert!(device_action_supported(DevicePlatform::Ios, "setPermission", None, Some(DevicePermission::Faceid)));
}

/// ts: Android settings carry the network switch and the focused package
#[test]
fn android_settings_carry_network_and_foreground_app() {
    let parsed = parse_device_settings(&json!({
        "networkEnabled": false,
        "foregroundApp": "com.android.settings"
    }))
    .unwrap();
    assert_eq!(parsed.network_enabled, Some(false));
    assert_eq!(parsed.foreground_app.as_deref(), Some("com.android.settings"));
    assert!(parse_device_settings(&json!({ "networkEnabled": "off" })).is_none());
    assert!(parse_device_settings(&json!({ "foregroundApp": "rm -rf /" })).is_none());
}
