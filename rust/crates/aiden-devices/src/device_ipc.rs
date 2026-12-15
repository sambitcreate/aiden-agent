//! Simulator tab IPC channel router & fail-closed validation.
//! Port of `main/services/devices/device-ipc.ts`.

use serde_json::Value;

use crate::shared::{
    DEVICE_HOST_ID_PATTERN, DEVICE_ID_PATTERN, DeviceActionInput, DeviceConsentKind, DeviceHostCheck,
    DeviceServiceState, DeviceSession, DeviceSessionOpenedBy, DeviceSettings, DeviceStreamGrant, DeviceToolId,
    DeviceToolchainState, LOCAL_DEVICE_HOST_ID, SshDeviceHostConfig, parse_device_action_input,
    parse_ssh_device_host_config,
};

const CHAT_ID_MAX_LENGTH: usize = 256;

pub const DEVICE_IPC_CHANNELS: &[&str] = &[
    "devices:get-state",
    "devices:consent",
    "devices:refresh",
    "devices:refresh-peers",
    "devices:open",
    "devices:close",
    "devices:action",
    "devices:settings",
    "devices:screenshot",
    "devices:stream-grant",
    "devices:toolchain",
    "devices:prune-tools",
    "devices:start-host",
    "devices:update-tool",
    "devices:inspect-tools",
    "devices:ssh-save",
    "devices:ssh-remove",
    "devices:ssh-test",
    "devices:remove-tools",
];

fn require_id(value: Option<&Value>, label: &str) -> Result<String, String> {
    let s = value.and_then(Value::as_str).ok_or_else(|| format!("A valid {label} is required."))?;
    if !DEVICE_ID_PATTERN.is_match(s) {
        return Err(format!("A valid {label} is required."));
    }
    Ok(s.to_string())
}

fn require_host_id(value: Option<&Value>) -> Result<String, String> {
    let s = value.and_then(Value::as_str).ok_or_else(|| "A valid device host is required.".to_string())?;
    if !DEVICE_HOST_ID_PATTERN.is_match(s) {
        return Err("A valid device host is required.".to_string());
    }
    Ok(s.to_string())
}

fn require_chat_id(value: Option<&Value>) -> Result<String, String> {
    let s =
        value.and_then(Value::as_str).ok_or_else(|| "A valid chat is required for a simulator session.".to_string())?;
    if s.is_empty() || s.chars().count() > CHAT_ID_MAX_LENGTH {
        return Err("A valid chat is required for a simulator session.".to_string());
    }
    Ok(s.to_string())
}

fn require_consent_kind(value: Option<&Value>) -> Result<DeviceConsentKind, String> {
    match value.and_then(Value::as_str) {
        Some("streaming") => Ok(DeviceConsentKind::Streaming),
        Some("agentAccess") => Ok(DeviceConsentKind::AgentAccess),
        Some("peerSharing") => Ok(DeviceConsentKind::PeerSharing),
        Some("mobileSharing") => Ok(DeviceConsentKind::MobileSharing),
        _ => Err("Unknown simulator consent.".to_string()),
    }
}

/// Sends one IPC event (`devices:state`, `devices:reveal`) to a renderer document.
pub type DeviceIpcSender = Box<dyn FnMut(&str, Value) + Send>;

pub trait DeviceIpcService {
    /// Binds a renderer document to state/reveal broadcasts (TS `registerDeviceHandlersWith`).
    fn subscribe_document(&mut self, _document_id: u64, _sender: DeviceIpcSender) {}
    /// Invalidates a destroyed document's subscription.
    fn unsubscribe_document(&mut self, _document_id: u64) {}
    fn load(&mut self) -> Result<DeviceServiceState, String>;
    fn grant_consent(&mut self, kind: DeviceConsentKind) -> Result<DeviceServiceState, String>;
    fn revoke_consent(&mut self, kind: DeviceConsentKind) -> Result<DeviceServiceState, String>;
    fn refresh(&mut self) -> Result<DeviceServiceState, String>;
    fn refresh_local(&mut self) -> Result<DeviceServiceState, String>;
    fn refresh_peers(&mut self) -> Result<DeviceServiceState, String>;
    fn open(
        &mut self,
        chat_id: &str,
        host_id: &str,
        device_id: &str,
        opened_by: DeviceSessionOpenedBy,
    ) -> Result<DeviceSession, String>;
    fn close(&mut self, chat_id: &str, host_id: &str, device_id: &str, shutdown: bool) -> Result<(), String>;
    fn action(&mut self, input: DeviceActionInput) -> Result<DeviceSettings, String>;
    fn settings(&mut self, host_id: &str, device_id: &str) -> Result<DeviceSettings, String>;
    fn screenshot(&mut self, host_id: &str, device_id: &str) -> Result<Vec<u8>, String>;
    fn stream_grant(&mut self) -> Result<DeviceStreamGrant, String>;
    fn toolchain(&mut self) -> Result<DeviceToolchainState, String>;
    fn prune_tools(&mut self) -> Result<DeviceToolchainState, String>;
    fn start_host(&mut self, host_id: &str) -> Result<DeviceServiceState, String>;
    fn update_tool(&mut self, host_id: &str, tool: DeviceToolId) -> Result<DeviceServiceState, String>;
    fn inspect_tools(&mut self) -> Result<DeviceServiceState, String>;
    fn save_ssh_host(&mut self, config: SshDeviceHostConfig) -> Result<DeviceServiceState, String>;
    fn remove_ssh_host(&mut self, host_id: &str) -> Result<DeviceServiceState, String>;
    fn test_ssh_host(&mut self, config: SshDeviceHostConfig) -> Result<DeviceHostCheck, String>;
    fn remove_tools(&mut self) -> Result<DeviceServiceState, String>;
}

#[derive(Debug, Clone, PartialEq)]
pub enum DeviceIpcReply {
    Json(Value),
    Bytes(Vec<u8>),
    Unit,
}

/// Dispatches one call for a renderer document, subscribing it to `devices:state` and
/// `devices:reveal` broadcasts on its first state read (TS `registerDeviceHandlersWith`).
pub fn dispatch_device_ipc_document<S: DeviceIpcService>(
    enabled: bool,
    document_valid: bool,
    document_id: u64,
    sender: DeviceIpcSender,
    service: &mut S,
    channel: &str,
    args: &[Value],
) -> Result<DeviceIpcReply, String> {
    let reply = dispatch_device_ipc(enabled, document_valid, service, channel, args)?;
    if channel == "devices:get-state" || channel == "devices:refresh" {
        service.subscribe_document(document_id, sender);
    }
    Ok(reply)
}

/// Invalidates a document's subscription when its renderer is destroyed.
pub fn invalidate_device_ipc_document<S: DeviceIpcService>(service: &mut S, document_id: u64) {
    service.unsubscribe_document(document_id);
}

pub fn dispatch_device_ipc<S: DeviceIpcService>(
    enabled: bool,
    document_valid: bool,
    service: &mut S,
    channel: &str,
    args: &[Value],
) -> Result<DeviceIpcReply, String> {
    if !DEVICE_IPC_CHANNELS.contains(&channel) {
        return Err(format!("Unknown channel: {channel}"));
    }
    if !enabled {
        return Err("Simulator devices are not enabled.".to_string());
    }
    if !document_valid {
        return Err("Stale renderer document.".to_string());
    }

    match channel {
        "devices:get-state" => Ok(DeviceIpcReply::Json(serde_json::to_value(service.load()?).unwrap_or_default())),
        "devices:consent" => {
            let kind = require_consent_kind(args.first())?;
            let granted =
                args.get(1).and_then(Value::as_bool).ok_or_else(|| "Invalid simulator consent.".to_string())?;
            let state = if granted { service.grant_consent(kind)? } else { service.revoke_consent(kind)? };
            Ok(DeviceIpcReply::Json(serde_json::to_value(state).unwrap_or_default()))
        }
        "devices:refresh" => {
            let state = match args.first() {
                None | Some(Value::Null) => service.refresh()?,
                Some(Value::String(s)) if s == "local" => service.refresh_local()?,
                _ => return Err("Invalid simulator request.".to_string()),
            };
            Ok(DeviceIpcReply::Json(serde_json::to_value(state).unwrap_or_default()))
        }
        "devices:refresh-peers" => {
            Ok(DeviceIpcReply::Json(serde_json::to_value(service.refresh_peers()?).unwrap_or_default()))
        }
        "devices:open" => {
            let obj =
                args.first().and_then(Value::as_object).ok_or_else(|| "Invalid simulator request.".to_string())?;
            let chat_id = require_chat_id(obj.get("chatId"))?;
            let host_id = match obj.get("hostId") {
                None => LOCAL_DEVICE_HOST_ID.to_string(),
                Some(v) => require_host_id(Some(v))?,
            };
            let device_id = require_id(obj.get("deviceId"), "simulator")?;
            let session = service.open(&chat_id, &host_id, &device_id, DeviceSessionOpenedBy::User)?;
            Ok(DeviceIpcReply::Json(serde_json::to_value(session).unwrap_or_default()))
        }
        "devices:close" => {
            let obj =
                args.first().and_then(Value::as_object).ok_or_else(|| "Invalid simulator request.".to_string())?;
            let shutdown = match obj.get("shutdown") {
                None => false,
                Some(v) => v.as_bool().ok_or_else(|| "Invalid simulator request.".to_string())?,
            };
            let chat_id = require_chat_id(obj.get("chatId"))?;
            let host_id = require_host_id(obj.get("hostId"))?;
            let device_id = require_id(obj.get("deviceId"), "simulator")?;
            service.close(&chat_id, &host_id, &device_id, shutdown)?;
            Ok(DeviceIpcReply::Unit)
        }
        "devices:action" => {
            let input = args
                .first()
                .and_then(parse_device_action_input)
                .ok_or_else(|| "Unsupported simulator action.".to_string())?;
            let settings = service.action(input)?;
            Ok(DeviceIpcReply::Json(serde_json::to_value(settings).unwrap_or_default()))
        }
        "devices:settings" => {
            let obj =
                args.first().and_then(Value::as_object).ok_or_else(|| "Invalid simulator request.".to_string())?;
            let host_id = require_host_id(obj.get("hostId"))?;
            let device_id = require_id(obj.get("deviceId"), "simulator")?;
            let settings = service.settings(&host_id, &device_id)?;
            Ok(DeviceIpcReply::Json(serde_json::to_value(settings).unwrap_or_default()))
        }
        "devices:screenshot" => {
            let obj =
                args.first().and_then(Value::as_object).ok_or_else(|| "Invalid simulator request.".to_string())?;
            let host_id = require_host_id(obj.get("hostId"))?;
            let device_id = require_id(obj.get("deviceId"), "simulator")?;
            let bytes = service.screenshot(&host_id, &device_id)?;
            Ok(DeviceIpcReply::Bytes(bytes))
        }
        "devices:stream-grant" => {
            Ok(DeviceIpcReply::Json(serde_json::to_value(service.stream_grant()?).unwrap_or_default()))
        }
        "devices:toolchain" => Ok(DeviceIpcReply::Json(serde_json::to_value(service.toolchain()?).unwrap_or_default())),
        "devices:prune-tools" => {
            Ok(DeviceIpcReply::Json(serde_json::to_value(service.prune_tools()?).unwrap_or_default()))
        }
        "devices:start-host" => {
            let host_id = require_host_id(args.first())?;
            Ok(DeviceIpcReply::Json(serde_json::to_value(service.start_host(&host_id)?).unwrap_or_default()))
        }
        "devices:update-tool" => {
            let obj =
                args.first().and_then(Value::as_object).ok_or_else(|| "Invalid simulator request.".to_string())?;
            let tool = match obj.get("tool").and_then(Value::as_str) {
                Some("hub") => DeviceToolId::Hub,
                Some("agent") => DeviceToolId::Agent,
                _ => return Err("Unknown simulator helper.".to_string()),
            };
            let host_id = require_host_id(obj.get("hostId"))?;
            Ok(DeviceIpcReply::Json(serde_json::to_value(service.update_tool(&host_id, tool)?).unwrap_or_default()))
        }
        "devices:inspect-tools" => {
            Ok(DeviceIpcReply::Json(serde_json::to_value(service.inspect_tools()?).unwrap_or_default()))
        }
        "devices:ssh-save" => {
            let config = args
                .first()
                .and_then(parse_ssh_device_host_config)
                .ok_or_else(|| "Check the SSH host's details and try again.".to_string())?;
            Ok(DeviceIpcReply::Json(serde_json::to_value(service.save_ssh_host(config)?).unwrap_or_default()))
        }
        "devices:ssh-remove" => {
            let host_id = require_host_id(args.first())?;
            Ok(DeviceIpcReply::Json(serde_json::to_value(service.remove_ssh_host(&host_id)?).unwrap_or_default()))
        }
        "devices:ssh-test" => {
            let config = args
                .first()
                .and_then(parse_ssh_device_host_config)
                .ok_or_else(|| "Check the SSH host's details and try again.".to_string())?;
            Ok(DeviceIpcReply::Json(serde_json::to_value(service.test_ssh_host(config)?).unwrap_or_default()))
        }
        "devices:remove-tools" => {
            Ok(DeviceIpcReply::Json(serde_json::to_value(service.remove_tools()?).unwrap_or_default()))
        }
        _ => Err(format!("Unknown channel: {channel}")),
    }
}
