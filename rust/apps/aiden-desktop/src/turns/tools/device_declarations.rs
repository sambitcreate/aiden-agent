//! What a model is told about the device tools.

use aiden_json::{Object, Value};

pub(super) const DEVICE_LIST_DESCRIPTION: &str = "List iOS Simulators and Android Emulators on this Mac and on SSH hosts the user connected, which platforms this Mac can run (with the reason when one cannot), whether each device is booted, and which are already open in this chat's Simulator tab. Call this before device_open when you do not know a device id.";
pub(super) const DEVICE_OPEN_DESCRIPTION: &str = "Open an iOS Simulator or Android Emulator for this chat: boots it if needed, starts its live stream, and shows it in the user's Simulator tab so they can watch. Returns the agent-device CLI invocation pinned to the device; drive the device with that CLI afterwards. A booted Android emulator's id becomes its serial.";
pub(super) const DEVICE_SCREENSHOT_DESCRIPTION: &str = "Capture the current screen of an open simulator or emulator as a PNG. Use it to see what the user sees; for taps and text use the agent-device CLI. Pass saveTo only when the user wants the screenshot kept as a file.";
pub(super) const DEVICE_CLOSE_DESCRIPTION: &str =
    "Remove a simulator or emulator from this chat's Simulator tab. Pass shutdown=true to also power it off.";

pub(super) fn device_tool_parameters(name: &str) -> Value {
    let id_prop = |description: &str| {
        aiden_json::json!({
            "type": "string",
            "minLength": 1,
            "maxLength": 128,
            "pattern": "^[A-Za-z0-9][A-Za-z0-9._-]*$",
            "description": description,
        })
    };
    match name {
        "device_list" | "device_open" => {
            let mut props = Object::new();
            props.insert(
                "hostId".to_string(),
                id_prop("Device host from device_list. Defaults to this Mac (\"local\")."),
            );
            if name == "device_open" {
                props.insert(
                    "deviceId".to_string(),
                    id_prop("Simulator UDID or emulator serial (or AVD name while it is off) from device_list."),
                );
                props.insert(
                    "platform".to_string(),
                    aiden_json::json!({
                        "anyOf": [
                            { "type": "string", "const": "ios" },
                            { "type": "string", "const": "android" }
                        ],
                        "description": "ios or android. Needed when deviceId is omitted and both platforms are available.",
                    }),
                );
            }
            aiden_json::json!({ "type": "object", "properties": Value::Object(props), "additionalProperties": false })
        }
        "device_screenshot" => {
            let mut props = Object::new();
            props.insert(
                "hostId".to_string(),
                id_prop("Device host from device_list. Defaults to this Mac (\"local\")."),
            );
            props.insert(
                "deviceId".to_string(),
                id_prop("Simulator UDID or emulator serial (or AVD name while it is off) from device_list."),
            );
            props.insert(
                "saveTo".to_string(),
                aiden_json::json!({
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 1024,
                    "description": "Also save the PNG to this path: inside this chat's workspace (a relative path is relative to it) or the user's Downloads folder. A folder gets a dated file name.",
                }),
            );
            aiden_json::json!({ "type": "object", "properties": Value::Object(props), "additionalProperties": false })
        }
        _ => {
            let mut props = Object::new();
            props.insert(
                "hostId".to_string(),
                id_prop("Device host from device_list. Defaults to this Mac (\"local\")."),
            );
            props.insert(
                "deviceId".to_string(),
                id_prop("Simulator UDID or emulator serial (or AVD name while it is off) from device_list."),
            );
            props.insert("shutdown".to_string(), aiden_json::json!({ "type": "boolean" }));
            aiden_json::json!({ "type": "object", "properties": Value::Object(props), "additionalProperties": false })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_device_tools_are_declared_as_main_declares_them() {
        let declared = [
            ("device_list", DEVICE_LIST_DESCRIPTION),
            ("device_open", DEVICE_OPEN_DESCRIPTION),
            ("device_screenshot", DEVICE_SCREENSHOT_DESCRIPTION),
            ("device_close", DEVICE_CLOSE_DESCRIPTION),
        ];
        for (name, description) in declared {
            aiden_testkit::assert_published(name, "default", description, &device_tool_parameters(name));
        }
    }
}
