//! port-of: renderer/shared/bot-computers.test.ts

use aiden_bot_computers::shared::{
    BOT_COMPUTER_VIEWER_HOST_ID, BotComputerAssignTarget, BotComputerBuildStep, BotComputerDefaultMode,
    BotComputerPointer, BotComputerSetupState, BotComputerUnsupportedReason, BotComputerViewerGrant,
    BotComputerViewerRequest, DeviceStreamGrant, bot_computer_max_running_choices, bot_computer_setup_summary,
    bot_computers_migration_notice_text, parse_bot_computer_assign_target, parse_bot_computer_force,
    parse_bot_computer_id, parse_bot_computer_name, parse_bot_computer_pointer, parse_bot_computer_viewer_grant,
    parse_bot_computer_viewer_request, parse_bot_computers_settings_patch,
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

/// main: settings patch, status parser, setup summary, and migration notice cover Linux maxRunning 1–4
#[test]
fn settings_take_as_many_computers_as_the_mac_can_run() {
    assert_eq!(bot_computer_max_running_choices(4), [1, 2, 3, 4]);
    assert_eq!(bot_computer_max_running_choices(2), [1, 2]);
    assert_eq!(bot_computer_max_running_choices(1), [1]);

    let running = |count: u8, limit: u8| {
        parse_bot_computers_settings_patch(&json!({ "maxRunning": count }), limit).map(|patch| patch.max_running)
    };
    assert_eq!(running(4, 4), Ok(Some(4)));
    assert!(running(5, 4).unwrap_err().starts_with("At most 4"));
    assert!(running(4, 3).unwrap_err().starts_with("At most 3"));
    assert!(running(2, 1).unwrap_err().starts_with("At most one"));
    assert!(running(0, 4).is_err());

    let mode = |mode: &str| {
        parse_bot_computers_settings_patch(&json!({ "defaultComputerMode": mode }), 4)
            .map(|patch| patch.default_computer_mode)
    };
    assert_eq!(mode("dedicated"), Ok(Some(BotComputerDefaultMode::Dedicated)));
    assert!(mode("other").is_err());
}

/// main: settings patch, status parser, setup summary, and migration notice cover Linux maxRunning 1–4
#[test]
fn setup_and_the_macos_migration_are_described_in_one_line() {
    let ready = |update_available| BotComputerSetupState::Ready {
        base_version: "13".to_owned(),
        base_build: "20261123-2671".to_owned(),
        update_available,
        element_control: None,
    };
    for (setup, summary) in [
        (
            BotComputerSetupState::Unsupported { reason: BotComputerUnsupportedReason::HostOs },
            "Bot computers need macOS 14 or later on this Mac.",
        ),
        (
            BotComputerSetupState::BuildingBase { step: BotComputerBuildStep::Create },
            "Setting up Debian Linux on the base computer…",
        ),
        (ready(false), "Ready (Debian 13)."),
        (ready(true), "Ready. A newer base (Debian 13) is available."),
    ] {
        assert_eq!(bot_computer_setup_summary(&setup), summary);
    }
    assert_eq!(
        bot_computers_migration_notice_text(58_000_000_000),
        "Bot computers now run Linux. Your Mac computers were removed and freed 58 GB. Set up to continue."
    );
    assert_eq!(
        bot_computers_migration_notice_text(0),
        "Bot computers now run Linux. Your Mac computers were removed. Set up to continue."
    );
}

/// main: shared/selectable computer parsers validate ids, names, targets, delete options, and VM status
#[test]
fn computer_ids_names_and_targets_are_checked() {
    for id in ["shared", "vm-123abc"] {
        assert_eq!(parse_bot_computer_id(id).as_deref(), Ok(id));
    }
    for id in [
        "../escape",
        "UPPER",
        "__proto__",
        "constructor",
        "prototype",
        "tostring",
        "tolocalestring",
        "valueof",
        "hasownproperty",
        "isprototypeof",
        "propertyisenumerable",
    ] {
        assert_eq!(parse_bot_computer_id(id), Err("Invalid computer id.".to_owned()), "{id}");
    }

    assert_eq!(parse_bot_computer_name("  Research VM  ").as_deref(), Ok("Research VM"));
    for (name, why) in [
        ("   ", "1–64"),
        ("bad\u{7}name", "control"),
        ("Safe\u{202e}name", "formatting"),
        ("Zero\u{200b}width", "formatting"),
    ] {
        assert!(parse_bot_computer_name(name).unwrap_err().contains(why), "{name:?}");
    }

    let new = |name: Option<&str>| BotComputerAssignTarget::New { name: name.map(str::to_owned) };
    for (value, target) in [
        (json!({ "kind": "shared" }), BotComputerAssignTarget::Shared),
        (
            json!({ "kind": "existing", "computerId": "vm-abc" }),
            BotComputerAssignTarget::Existing { computer_id: "vm-abc".to_owned() },
        ),
        (json!({ "kind": "new" }), new(None)),
        (json!({ "kind": "new", "name": " Lab " }), new(Some("Lab"))),
    ] {
        assert_eq!(parse_bot_computer_assign_target(&value), Ok(target));
    }
    for value in [
        json!({ "kind": "shared", "extra": 1 }),
        json!({ "kind": "existing", "computerId": "../bad" }),
        json!({ "kind": "other" }),
    ] {
        assert!(parse_bot_computer_assign_target(&value).is_err(), "{value}");
    }

    for action in ["Delete", "Reset"] {
        assert_eq!(parse_bot_computer_force(action, None), Ok(false));
        assert_eq!(parse_bot_computer_force(action, Some(&json!({ "force": true }))), Ok(true));
        assert!(parse_bot_computer_force(action, Some(&json!({ "force": "yes" }))).unwrap_err().starts_with(action));
    }
}
