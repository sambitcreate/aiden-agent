//! port-of: renderer/lib/device-stream-mobile-fixture.test.ts

use aiden_devices::device_stream::{
    ios_button_packet, ios_display_rotation, ios_hardware_keyboard_packet, ios_orientation_packet, ios_raw_point,
    ios_touch_packet, parse_ios_screen_config, tagged_json,
};
use serde_json::Value;

/// `mobileSimulators` in the Aiden Remote contract the phone viewers also read.
fn fixture() -> Value {
    let contract = include_str!("../../../../../protocol/aiden-remote/v1/fixtures/contract.json");
    serde_json::from_str::<Value>(contract).unwrap()["mobileSimulators"].take()
}

fn tag(vector: &Value) -> u8 {
    u8::try_from(vector["tag"].as_u64().unwrap()).unwrap()
}

/// ts: the shared phone input vectors are what the desktop encoder sends
#[test]
fn the_shared_phone_input_vectors_are_what_the_desktop_encoder_sends() {
    let fixture = fixture();
    let vectors = fixture["inputMessages"].as_array().unwrap();
    assert!(!vectors.is_empty());
    for vector in vectors {
        let (command, screen) = (&vector["command"], &vector["screen"]);
        let text = |key: &str| command[key].as_str().unwrap();
        let packet = match text("kind") {
            "hardwareKeyboard" => ios_hardware_keyboard_packet(false),
            "button" => ios_button_packet(text("button")),
            "touch" => {
                let config = parse_ios_screen_config(&tagged_json(0x82, screen));
                assert_eq!(config.is_none(), screen.is_null(), "{vector}");
                let rotation = config.as_ref().map_or(0, ios_display_rotation);
                let at = |key: &str| command[key].as_f64().unwrap();
                let (x, y) = ios_raw_point((at("x"), at("y")), rotation);
                ios_touch_packet(text("phase"), x, y)
            }
            "rotate" => {
                let config = parse_ios_screen_config(&tagged_json(0x82, screen));
                assert_eq!(config.is_none(), screen.is_null(), "{vector}");
                let orientations = ["portrait", "landscape_left", "portrait_upside_down", "landscape_right"];
                let current = config.as_ref().map_or("portrait", |(_, _, orientation)| orientation.as_str());
                let index = orientations.iter().position(|entry| *entry == current).unwrap_or(0);
                let next = orientations[(index + 1) % orientations.len()];
                ios_orientation_packet(next)
            }
            other => panic!("unknown command {other}"),
        };
        assert_eq!(packet[0], tag(vector), "{vector}");
        assert_eq!(serde_json::from_slice::<Value>(&packet[1..]).unwrap(), vector["payload"], "{vector}");
    }
}

/// ts: the shared phone screen-config vectors decode as the desktop decodes them
#[test]
fn the_shared_phone_screen_config_vectors_decode_as_the_desktop_decodes_them() {
    let fixture = fixture();
    for vector in fixture["screenConfigs"].as_array().unwrap() {
        let decoded = parse_ios_screen_config(&tagged_json(tag(vector), &vector["payload"]))
            .map(|(width, height, orientation)| {
                serde_json::json!({ "width": width, "height": height, "orientation": orientation })
            })
            .unwrap_or_default();
        assert_eq!(decoded, vector["screen"], "{}", vector["payload"]);
    }
}
