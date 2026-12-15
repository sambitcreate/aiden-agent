//! port-of: renderer/shared/bot-computers.test.ts

use aiden_bot_computers::shared::{
    BOT_COMPUTER_VIEWER_HOST_ID, BotComputerPointer, BotComputerViewerGrant, BotComputerViewerRequest,
    DeviceStreamGrant, parse_bot_computer_pointer, parse_bot_computer_viewer_grant, parse_bot_computer_viewer_request,
};
use serde_json::{Value, json};

const NOW: u64 = 1_800_000_000_000;

fn grant(overrides: Option<Value>) -> Value {
    let mut base = json!({
        "hostId": BOT_COMPUTER_VIEWER_HOST_ID,
        "deviceId": "aiden-bot-0123456789abcdef",
        "grant": { "origin": "http://127.0.0.1:52100", "token": "a".repeat(43), "expiresAt": NOW + 60_000 },
    });
    if let Some(Value::Object(map)) = overrides {
        base.as_object_mut().unwrap().extend(map);
    }
    base
}

/// ts: the renderer takes a viewer grant only for the viewer host, a device id and a live loopback grant
#[test]
fn the_renderer_takes_a_viewer_grant_only_for_the_viewer_host_a_device_id_and_a_live_loopback_grant() {
    let expected = BotComputerViewerGrant {
        host_id: BOT_COMPUTER_VIEWER_HOST_ID.to_owned(),
        device_id: "aiden-bot-0123456789abcdef".to_owned(),
        grant: DeviceStreamGrant {
            origin: "http://127.0.0.1:52100".to_owned(),
            token: "a".repeat(43),
            expires_at: NOW + 60_000,
        },
    };
    assert_eq!(parse_bot_computer_viewer_grant(&grant(None), NOW), Some(expected));
    assert_eq!(parse_bot_computer_viewer_grant(&grant(Some(json!({ "hostId": "local" }))), NOW), None);
    assert_eq!(parse_bot_computer_viewer_grant(&grant(Some(json!({ "deviceId": "../vm" }))), NOW), None);
    assert_eq!(
        parse_bot_computer_viewer_grant(
            &grant(Some(
                json!({ "grant": { "origin": "http://192.168.1.4:52100", "token": "a".repeat(43), "expiresAt": NOW + 1 } })
            )),
            NOW
        ),
        None
    );
    assert_eq!(parse_bot_computer_viewer_grant(&grant(None), NOW + 60_000), None);
    assert_eq!(parse_bot_computer_viewer_grant(&Value::Null, NOW), None);
}

/// ts: the viewer request is { start } and nothing else
#[test]
fn the_viewer_request_is_start_and_nothing_else() {
    assert_eq!(parse_bot_computer_viewer_request(None), Ok(BotComputerViewerRequest { start: false }));
    assert_eq!(parse_bot_computer_viewer_request(Some(&json!({}))), Ok(BotComputerViewerRequest { start: false }));
    assert_eq!(
        parse_bot_computer_viewer_request(Some(&json!({ "start": true }))),
        Ok(BotComputerViewerRequest { start: true })
    );
    for bad in [json!({ "start": 1 }), json!({ "start": true, "vmName": "x" }), json!([]), json!("start"), Value::Null]
    {
        let err = parse_bot_computer_viewer_request(Some(&bad)).unwrap_err();
        assert!(err.contains("start: boolean"), "{err}");
    }
}

/// ts: a pointer must sit inside its screen
#[test]
fn a_pointer_must_sit_inside_its_screen() {
    assert_eq!(
        parse_bot_computer_pointer(&json!({ "x": 0, "y": 768, "width": 1024, "height": 768 })),
        Some(BotComputerPointer { x: 0.0, y: 768.0, width: 1024.0, height: 768.0 })
    );
    assert_eq!(parse_bot_computer_pointer(&json!({ "x": 1025, "y": 0, "width": 1024, "height": 768 })), None);
    assert_eq!(parse_bot_computer_pointer(&json!({ "x": -1, "y": 0, "width": 1024, "height": 768 })), None);
    assert_eq!(parse_bot_computer_pointer(&json!({ "x": 1, "y": 1, "width": 0, "height": 768 })), None);
    assert_eq!(parse_bot_computer_pointer(&json!({ "x": 1, "y": 1, "width": 1024, "height": Value::Null })), None);
    assert_eq!(parse_bot_computer_pointer(&Value::Null), None);
}
