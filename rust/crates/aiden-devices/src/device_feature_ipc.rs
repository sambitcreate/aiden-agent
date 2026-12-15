//! Device power features IPC channel router & fail-closed validation.
//! Port of `main/services/devices/device-feature-ipc.ts`.

use serde_json::Value;

use crate::shared::{
    DEVICE_HOST_ID_PATTERN, DEVICE_ID_PATTERN, DeviceFeatureTarget, DeviceRecordingInfo, DeviceSaveResult,
    is_device_chat_id, is_device_recording_id, parse_device_feature_target,
};

pub const MAX_FRAMED_SCREENSHOT_BYTES: usize = 32 * 1024 * 1024;
const PNG_SIGNATURE: &[u8; 8] = &[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];

pub const DEVICE_FEATURE_IPC_CHANNELS: &[&str] = &[
    "devices:erase",
    "devices:clipboard-paste",
    "devices:clipboard-copy",
    "devices:recordings-list",
    "devices:recording-start",
    "devices:recording-stop",
    "devices:recording-save",
    "devices:recording-discard",
    "devices:screenshot-save",
    "devices:framed-screenshot-save",
    "devices:reveal-saved",
];

pub fn validate_framed_png(bytes: &[u8]) -> Result<&[u8], String> {
    if bytes.len() <= PNG_SIGNATURE.len()
        || bytes.len() > MAX_FRAMED_SCREENSHOT_BYTES
        || !bytes.starts_with(PNG_SIGNATURE)
    {
        return Err("The framed screenshot was not a valid image.".to_string());
    }
    Ok(bytes)
}

fn require_save_target(obj: &serde_json::Map<String, Value>) -> Result<(String, String), String> {
    let host_id = obj
        .get("hostId")
        .and_then(Value::as_str)
        .filter(|s| DEVICE_HOST_ID_PATTERN.is_match(s))
        .ok_or_else(|| "A valid device host is required.".to_string())?;
    let device_id = obj
        .get("deviceId")
        .and_then(Value::as_str)
        .filter(|s| DEVICE_ID_PATTERN.is_match(s))
        .ok_or_else(|| "A valid simulator is required.".to_string())?;
    Ok((host_id.to_string(), device_id.to_string()))
}

fn require_recording_id(value: Option<&Value>) -> Result<String, String> {
    let obj = value.and_then(Value::as_object).ok_or_else(|| "Invalid simulator request.".to_string())?;
    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| is_device_recording_id(s))
        .ok_or_else(|| "A valid recording is required.".to_string())?;
    Ok(id.to_string())
}

pub trait DeviceFeatureIpcPort {
    fn erase(&mut self, target: DeviceFeatureTarget) -> Result<(bool, String), String>;
    fn paste_from_host(&mut self, target: DeviceFeatureTarget) -> Result<usize, String>;
    fn copy_to_host(&mut self, target: DeviceFeatureTarget) -> Result<usize, String>;
    fn recordings(&self) -> Vec<DeviceRecordingInfo>;
    fn start_recording(&mut self, chat_id: &str, target: DeviceFeatureTarget) -> Result<DeviceRecordingInfo, String>;
    fn stop_recording(&mut self, id: &str) -> Result<DeviceRecordingInfo, String>;
    fn save_recording(&mut self, id: &str, chosen: Option<String>) -> Result<DeviceSaveResult, String>;
    fn discard_recording(&mut self, id: &str) -> Result<(), String>;
    fn save_screenshot(
        &mut self,
        host_id: &str,
        device_id: &str,
        chosen: Option<String>,
    ) -> Result<DeviceSaveResult, String>;
    fn save_framed_screenshot(
        &mut self,
        host_id: &str,
        device_id: &str,
        png: &[u8],
        chosen: Option<String>,
    ) -> Result<DeviceSaveResult, String>;
    fn is_saved_path(&self, path: &str) -> bool;
    fn reveal_in_finder(&mut self, path: &str);
}

#[allow(clippy::too_many_arguments)]
pub fn dispatch_device_feature_ipc<P: DeviceFeatureIpcPort>(
    enabled: bool,
    document_valid: bool,
    document_alive_after_dialog: bool,
    port: &mut P,
    channel: &str,
    arg: Option<&Value>,
    framed_png: Option<&[u8]>,
    dialog_choice: Option<String>,
) -> Result<Value, String> {
    if !DEVICE_FEATURE_IPC_CHANNELS.contains(&channel) {
        return Err(format!("Unknown channel: {channel}"));
    }
    if !enabled {
        return Err("Simulator devices are not enabled.".to_string());
    }
    if !document_valid {
        return Err("Simulator access requires the active application document.".to_string());
    }

    let chosen = if document_alive_after_dialog { dialog_choice } else { None };

    match channel {
        "devices:erase" => {
            let target = arg
                .and_then(parse_device_feature_target)
                .ok_or_else(|| "A valid simulator is required.".to_string())?;
            let (was_booted, device_id) = port.erase(target)?;
            Ok(serde_json::json!({ "wasBooted": was_booted, "deviceId": device_id }))
        }
        "devices:clipboard-paste" => {
            let target = arg
                .and_then(parse_device_feature_target)
                .ok_or_else(|| "A valid simulator is required.".to_string())?;
            let bytes = port.paste_from_host(target)?;
            Ok(serde_json::json!({ "bytes": bytes }))
        }
        "devices:clipboard-copy" => {
            let target = arg
                .and_then(parse_device_feature_target)
                .ok_or_else(|| "A valid simulator is required.".to_string())?;
            let bytes = port.copy_to_host(target)?;
            Ok(serde_json::json!({ "bytes": bytes }))
        }
        "devices:recordings-list" => Ok(serde_json::to_value(port.recordings()).unwrap_or_default()),
        "devices:recording-start" => {
            let obj = arg.and_then(Value::as_object).ok_or_else(|| "Invalid simulator request.".to_string())?;
            let chat_id = obj
                .get("chatId")
                .and_then(Value::as_str)
                .filter(|s| is_device_chat_id(s))
                .ok_or_else(|| "A valid chat is required for a recording.".to_string())?;
            let target = arg
                .and_then(parse_device_feature_target)
                .ok_or_else(|| "A valid simulator is required.".to_string())?;
            Ok(serde_json::to_value(port.start_recording(chat_id, target)?).unwrap_or_default())
        }
        "devices:recording-stop" => {
            let id = require_recording_id(arg)?;
            Ok(serde_json::to_value(port.stop_recording(&id)?).unwrap_or_default())
        }
        "devices:recording-save" => {
            let id = require_recording_id(arg)?;
            Ok(serde_json::to_value(port.save_recording(&id, chosen)?).unwrap_or_default())
        }
        "devices:recording-discard" => {
            let id = require_recording_id(arg)?;
            port.discard_recording(&id)?;
            Ok(Value::Null)
        }
        "devices:screenshot-save" => {
            let obj = arg.and_then(Value::as_object).ok_or_else(|| "Invalid simulator request.".to_string())?;
            let (host_id, device_id) = require_save_target(obj)?;
            Ok(serde_json::to_value(port.save_screenshot(&host_id, &device_id, chosen)?).unwrap_or_default())
        }
        "devices:framed-screenshot-save" => {
            let obj = arg.and_then(Value::as_object).ok_or_else(|| "Invalid simulator request.".to_string())?;
            let (host_id, device_id) = require_save_target(obj)?;
            let png = validate_framed_png(framed_png.unwrap_or(&[]))?;
            Ok(serde_json::to_value(port.save_framed_screenshot(&host_id, &device_id, png, chosen)?)
                .unwrap_or_default())
        }
        "devices:reveal-saved" => {
            let obj = arg.and_then(Value::as_object).ok_or_else(|| "Invalid simulator request.".to_string())?;
            let path = obj
                .get("path")
                .and_then(Value::as_str)
                .filter(|p| port.is_saved_path(p))
                .ok_or_else(|| "Only files saved from the Simulator tab can be revealed.".to_string())?;
            port.reveal_in_finder(path);
            Ok(Value::Null)
        }
        _ => Err(format!("Unknown channel: {channel}")),
    }
}
