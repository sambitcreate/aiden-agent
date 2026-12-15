//! port-of: main/services/devices/device-ipc.test.ts

use std::collections::BTreeMap;

use aiden_devices::device_ipc::{
    DEVICE_IPC_CHANNELS, DeviceIpcReply, DeviceIpcSender, DeviceIpcService, dispatch_device_ipc,
    dispatch_device_ipc_document, invalidate_device_ipc_document,
};
use aiden_devices::device_runtime::DeviceRevealTarget;
use aiden_devices::shared::{
    DeviceActionInput, DeviceConsent, DeviceConsentKind, DeviceHostCheck, DeviceHostStatus, DeviceServiceState,
    DeviceSession, DeviceSessionOpenedBy, DeviceSettings, DeviceStreamGrant, DeviceToolId, DeviceToolchainState,
    SshDeviceHostConfig, ToolVersionSummary,
};
use serde_json::{Value, json};

struct FakeService {
    calls: Vec<(String, Value)>,
    last_opened_by: Option<DeviceSessionOpenedBy>,
    documents: BTreeMap<u64, DeviceIpcSender>,
    state: DeviceServiceState,
}

impl FakeService {
    fn new() -> Self {
        Self { calls: Vec::new(), last_opened_by: None, documents: BTreeMap::new(), state: Self::empty_state() }
    }

    fn record(&mut self, name: &str) {
        self.calls.push((name.to_string(), Value::Null));
    }

    fn record_args(&mut self, name: &str, args: Value) {
        self.calls.push((name.to_string(), args));
    }

    fn emit_state(&mut self) {
        let state = serde_json::to_value(&self.state).unwrap();
        for sender in self.documents.values_mut() {
            sender("devices:state", state.clone());
        }
    }

    fn emit_reveal(&mut self, chat_id: &str, target: Option<DeviceRevealTarget>) {
        let mut payload = json!({ "chatId": chat_id });
        if let Some(target) = target {
            payload["hostId"] = json!(target.host_id);
            payload["deviceId"] = json!(target.device_id);
        }
        for sender in self.documents.values_mut() {
            sender("devices:reveal", payload.clone());
        }
    }

    fn empty_state() -> DeviceServiceState {
        DeviceServiceState {
            host_status: DeviceHostStatus::Ready,
            host_statuses: BTreeMap::new(),
            hosts: vec![],
            consent: DeviceConsent::default(),
            devices: vec![],
            sessions: vec![],
            tool_versions: ToolVersionSummary { hub: "0.12.0".to_string(), agent: "0.21.12".to_string() },
            unavailable_reason: None,
            ssh_hosts: None,
        }
    }
}

impl DeviceIpcService for FakeService {
    fn subscribe_document(&mut self, document_id: u64, sender: DeviceIpcSender) {
        self.documents.entry(document_id).or_insert(sender);
    }
    fn unsubscribe_document(&mut self, document_id: u64) {
        self.documents.remove(&document_id);
    }
    fn load(&mut self) -> Result<DeviceServiceState, String> {
        self.record("load");
        Ok(Self::empty_state())
    }
    fn grant_consent(&mut self, kind: DeviceConsentKind) -> Result<DeviceServiceState, String> {
        self.record_args("grantConsent", json!(kind_name(kind)));
        Ok(Self::empty_state())
    }
    fn revoke_consent(&mut self, kind: DeviceConsentKind) -> Result<DeviceServiceState, String> {
        self.record_args("revokeConsent", json!(kind_name(kind)));
        Ok(Self::empty_state())
    }
    fn refresh(&mut self) -> Result<DeviceServiceState, String> {
        self.record("refresh");
        Ok(Self::empty_state())
    }
    fn refresh_local(&mut self) -> Result<DeviceServiceState, String> {
        self.record("refreshLocal");
        Ok(Self::empty_state())
    }
    fn refresh_peers(&mut self) -> Result<DeviceServiceState, String> {
        self.record("refreshPeers");
        Ok(Self::empty_state())
    }
    fn open(
        &mut self,
        chat_id: &str,
        host_id: &str,
        device_id: &str,
        opened_by: DeviceSessionOpenedBy,
    ) -> Result<DeviceSession, String> {
        self.record_args(
            "open",
            json!({ "chatId": chat_id, "hostId": host_id, "deviceId": device_id, "openedBy": match opened_by {
                DeviceSessionOpenedBy::User => "user",
                DeviceSessionOpenedBy::Agent => "agent",
            } }),
        );
        self.last_opened_by = Some(opened_by);
        Ok(DeviceSession {
            chat_id: chat_id.to_string(),
            host_id: host_id.to_string(),
            device_id: device_id.to_string(),
            opened_by,
        })
    }
    fn close(&mut self, chat_id: &str, host_id: &str, device_id: &str, shutdown: bool) -> Result<(), String> {
        self.record_args(
            "close",
            json!({ "chatId": chat_id, "hostId": host_id, "deviceId": device_id, "shutdown": shutdown }),
        );
        Ok(())
    }
    fn action(&mut self, input: DeviceActionInput) -> Result<DeviceSettings, String> {
        let value = serde_json::to_value(&input).unwrap();
        let mut stripped = value.as_object().cloned().unwrap_or_default();
        stripped.remove("hostId");
        stripped.remove("deviceId");
        self.record_args("action", Value::Object(stripped));
        Ok(DeviceSettings::default())
    }
    fn settings(&mut self, host_id: &str, device_id: &str) -> Result<DeviceSettings, String> {
        self.record_args("settings", json!({ "hostId": host_id, "deviceId": device_id }));
        Ok(DeviceSettings::default())
    }
    fn screenshot(&mut self, host_id: &str, device_id: &str) -> Result<Vec<u8>, String> {
        self.record_args("screenshot", json!({ "hostId": host_id, "deviceId": device_id }));
        Ok(vec![0x89, 0x50])
    }
    fn stream_grant(&mut self) -> Result<DeviceStreamGrant, String> {
        self.record("streamGrant");
        Ok(DeviceStreamGrant { origin: "http://127.0.0.1:5000".to_string(), token: "A".repeat(43), expires_at: 99_999 })
    }
    fn toolchain(&mut self) -> Result<DeviceToolchainState, String> {
        self.record("toolchain");
        Ok(DeviceToolchainState { tools: vec![] })
    }
    fn prune_tools(&mut self) -> Result<DeviceToolchainState, String> {
        self.record("pruneTools");
        Ok(DeviceToolchainState { tools: vec![] })
    }
    fn start_host(&mut self, host_id: &str) -> Result<DeviceServiceState, String> {
        self.record_args("startHost", json!(host_id));
        Ok(Self::empty_state())
    }
    fn update_tool(&mut self, host_id: &str, tool: DeviceToolId) -> Result<DeviceServiceState, String> {
        self.record_args(
            "updateTool",
            json!({ "hostId": host_id, "tool": match tool { DeviceToolId::Hub => "hub", DeviceToolId::Agent => "agent" } }),
        );
        Ok(Self::empty_state())
    }
    fn inspect_tools(&mut self) -> Result<DeviceServiceState, String> {
        self.record("inspectTools");
        Ok(Self::empty_state())
    }
    fn save_ssh_host(&mut self, config: SshDeviceHostConfig) -> Result<DeviceServiceState, String> {
        self.record_args("saveSshHost", serde_json::to_value(&config).unwrap());
        Ok(Self::empty_state())
    }
    fn remove_ssh_host(&mut self, host_id: &str) -> Result<DeviceServiceState, String> {
        self.record_args("removeSshHost", json!(host_id));
        Ok(Self::empty_state())
    }
    fn test_ssh_host(&mut self, config: SshDeviceHostConfig) -> Result<DeviceHostCheck, String> {
        self.record_args("testSshHost", serde_json::to_value(&config).unwrap());
        Ok(DeviceHostCheck::Local)
    }
    fn remove_tools(&mut self) -> Result<DeviceServiceState, String> {
        self.record("removeTools");
        Ok(Self::empty_state())
    }
}

fn kind_name(kind: DeviceConsentKind) -> &'static str {
    match kind {
        DeviceConsentKind::Streaming => "streaming",
        DeviceConsentKind::AgentAccess => "agentAccess",
        DeviceConsentKind::PeerSharing => "peerSharing",
        DeviceConsentKind::MobileSharing => "mobileSharing",
    }
}

fn call_names(svc: &FakeService) -> Vec<String> {
    svc.calls.iter().map(|(name, _)| name.clone()).collect()
}

/// ts: every devices channel is registered and refused while the flag is off
#[test]
fn every_devices_channel_refused_while_flag_off() {
    let mut svc = FakeService::new();
    assert_eq!(DEVICE_IPC_CHANNELS.len(), 19);
    for channel in DEVICE_IPC_CHANNELS {
        let err = dispatch_device_ipc(false, true, &mut svc, channel, &[json!("streaming"), json!(true)]).unwrap_err();
        assert_eq!(err, "Simulator devices are not enabled.", "{channel}");
    }
    assert!(svc.calls.is_empty());
}

/// ts: calls from a stale document are refused before the service runs
#[test]
fn stale_document_refused_before_service() {
    let mut svc = FakeService::new();
    for channel in DEVICE_IPC_CHANNELS {
        let err = dispatch_device_ipc(true, false, &mut svc, channel, &[]).unwrap_err();
        assert_eq!(err, "Stale renderer document.", "{channel}");
    }
    assert!(svc.calls.is_empty());
}

/// ts: inputs are validated and user opens are always attributed to the user
#[test]
fn inputs_validated_and_opens_attributed_to_user() {
    let mut svc = FakeService::new();
    assert_eq!(
        dispatch_device_ipc(true, true, &mut svc, "devices:consent", &[json!("everything"), json!(true)]).unwrap_err(),
        "Unknown simulator consent."
    );
    assert_eq!(
        dispatch_device_ipc(true, true, &mut svc, "devices:consent", &[json!("streaming"), json!("yes")]).unwrap_err(),
        "Invalid simulator consent."
    );
    assert_eq!(
        dispatch_device_ipc(true, true, &mut svc, "devices:open", &[Value::Null]).unwrap_err(),
        "Invalid simulator request."
    );
    assert_eq!(
        dispatch_device_ipc(true, true, &mut svc, "devices:open", &[json!({ "chatId": "c", "deviceId": "../etc" })])
            .unwrap_err(),
        "A valid simulator is required."
    );
    assert_eq!(
        dispatch_device_ipc(true, true, &mut svc, "devices:open", &[json!({ "chatId": "", "deviceId": "ABC" })])
            .unwrap_err(),
        "A valid chat is required for a simulator session."
    );
    assert_eq!(
        dispatch_device_ipc(true, true, &mut svc, "devices:open", &[json!({ "chatId": "c", "deviceId": "-s" })])
            .unwrap_err(),
        "A valid simulator is required."
    );
    assert_eq!(
        dispatch_device_ipc(
            true,
            true,
            &mut svc,
            "devices:close",
            &[json!({ "chatId": "c", "hostId": "local", "deviceId": "ABC", "shutdown": "yes" })]
        )
        .unwrap_err(),
        "Invalid simulator request."
    );
    assert_eq!(
        dispatch_device_ipc(true, true, &mut svc, "devices:refresh", &[json!("all")]).unwrap_err(),
        "Invalid simulator request."
    );
    assert!(svc.calls.is_empty());

    dispatch_device_ipc(true, true, &mut svc, "devices:consent", &[json!("streaming"), json!(true)]).unwrap();
    dispatch_device_ipc(true, true, &mut svc, "devices:consent", &[json!("agentAccess"), json!(false)]).unwrap();
    dispatch_device_ipc(true, true, &mut svc, "devices:consent", &[json!("mobileSharing"), json!(true)]).unwrap();
    dispatch_device_ipc(
        true,
        true,
        &mut svc,
        "devices:open",
        &[json!({ "chatId": "chat-1", "deviceId": "ABC-123", "openedBy": "agent" })],
    )
    .unwrap();
    dispatch_device_ipc(
        true,
        true,
        &mut svc,
        "devices:close",
        &[json!({ "chatId": "chat-1", "hostId": "local", "deviceId": "ABC-123" })],
    )
    .unwrap();
    dispatch_device_ipc(
        true,
        true,
        &mut svc,
        "devices:open",
        &[json!({ "chatId": "chat-1", "deviceId": "Pixel_9_API_35" })],
    )
    .unwrap();
    assert_eq!(
        svc.calls,
        vec![
            ("grantConsent".to_string(), json!("streaming")),
            ("revokeConsent".to_string(), json!("agentAccess")),
            ("grantConsent".to_string(), json!("mobileSharing")),
            (
                "open".to_string(),
                json!({ "chatId": "chat-1", "hostId": "local", "deviceId": "ABC-123", "openedBy": "user" })
            ),
            (
                "close".to_string(),
                json!({ "chatId": "chat-1", "hostId": "local", "deviceId": "ABC-123", "shutdown": false })
            ),
            (
                "open".to_string(),
                json!({ "chatId": "chat-1", "hostId": "local", "deviceId": "Pixel_9_API_35", "openedBy": "user" })
            ),
        ]
    );
    assert_eq!(svc.last_opened_by, Some(DeviceSessionOpenedBy::User));
}

/// ts: state changes reach subscribed documents until they are invalidated
#[test]
fn state_changes_reach_subscribed_documents_until_invalidated() {
    let mut svc = FakeService::new();
    let sent = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(String, Value)>::new()));
    let sent_sink = std::sync::Arc::clone(&sent);
    let sender: DeviceIpcSender = Box::new(move |channel, payload| {
        sent_sink.lock().unwrap().push((channel.to_string(), payload));
    });
    dispatch_device_ipc_document(true, true, 1, sender, &mut svc, "devices:get-state", &[]).unwrap();
    dispatch_device_ipc_document(true, true, 1, Box::new(|_, _| {}), &mut svc, "devices:refresh", &[]).unwrap();
    svc.state.host_status = DeviceHostStatus::Starting;
    svc.emit_state();
    assert_eq!(sent.lock().unwrap().len(), 1, "a document subscribes once");
    assert_eq!(sent.lock().unwrap()[0].0, "devices:state");
    svc.emit_reveal("chat-1", None);
    assert_eq!(sent.lock().unwrap()[1], ("devices:reveal".to_string(), json!({ "chatId": "chat-1" })));
    svc.emit_reveal(
        "chat-1",
        Some(DeviceRevealTarget { host_id: "local".to_string(), device_id: "ABC-123".to_string() }),
    );
    assert_eq!(
        sent.lock().unwrap()[2],
        ("devices:reveal".to_string(), json!({ "chatId": "chat-1", "hostId": "local", "deviceId": "ABC-123" }))
    );
    invalidate_device_ipc_document(&mut svc, 1);
    svc.state.host_status = DeviceHostStatus::Ready;
    svc.emit_state();
    svc.emit_reveal("chat-1", None);
    assert_eq!(sent.lock().unwrap().len(), 3);
}

/// ts: actions are parsed fail-closed and screenshots return plain bytes
#[test]
fn actions_parsed_fail_closed_and_screenshots_return_bytes() {
    let mut svc = FakeService::new();
    assert_eq!(
        dispatch_device_ipc(
            true,
            true,
            &mut svc,
            "devices:action",
            &[json!({ "hostId": "local", "deviceId": "ABC", "type": "exec", "command": "id" })]
        )
        .unwrap_err(),
        "Unsupported simulator action."
    );
    assert_eq!(
        dispatch_device_ipc(
            true,
            true,
            &mut svc,
            "devices:action",
            &[json!({ "hostId": "local", "deviceId": "ABC", "type": "openUrl", "url": "file:///etc" })]
        )
        .unwrap_err(),
        "Unsupported simulator action."
    );
    assert_eq!(
        dispatch_device_ipc(
            true,
            true,
            &mut svc,
            "devices:settings",
            &[json!({ "hostId": "local", "deviceId": "a/b" })]
        )
        .unwrap_err(),
        "A valid simulator is required."
    );
    assert_eq!(
        dispatch_device_ipc(true, true, &mut svc, "devices:screenshot", &[json!({ "deviceId": "ABC" })]).unwrap_err(),
        "A valid device host is required."
    );
    assert!(svc.calls.is_empty());

    let action = json!({ "hostId": "local", "deviceId": "ABC", "type": "setAppearance", "value": "dark", "extra": 1 });
    dispatch_device_ipc(true, true, &mut svc, "devices:action", &[action]).unwrap();
    dispatch_device_ipc(true, true, &mut svc, "devices:settings", &[json!({ "hostId": "local", "deviceId": "ABC" })])
        .unwrap();
    let png = dispatch_device_ipc(
        true,
        true,
        &mut svc,
        "devices:screenshot",
        &[json!({ "hostId": "local", "deviceId": "ABC" })],
    )
    .unwrap();
    assert_eq!(png, DeviceIpcReply::Bytes(vec![0x89, 0x50]));
    assert_eq!(
        svc.calls,
        vec![
            ("action".to_string(), json!({ "type": "setAppearance", "value": "dark" })),
            ("settings".to_string(), json!({ "hostId": "local", "deviceId": "ABC" })),
            ("screenshot".to_string(), json!({ "hostId": "local", "deviceId": "ABC" })),
        ]
    );
}

/// ts: SSH host and tool-version channels refuse malformed input before the service runs
#[test]
fn ssh_and_tool_channels_refuse_malformed_input() {
    let mut svc = FakeService::new();
    let host = json!({ "id": "ssh-abc123", "label": "Mac mini", "target": "me@mini.local", "port": 2222 });
    assert_eq!(
        dispatch_device_ipc(true, true, &mut svc, "devices:start-host", &[json!("../local")]).unwrap_err(),
        "A valid device host is required."
    );
    assert_eq!(
        dispatch_device_ipc(
            true,
            true,
            &mut svc,
            "devices:update-tool",
            &[json!({ "hostId": "local", "tool": "npm" })]
        )
        .unwrap_err(),
        "Unknown simulator helper."
    );
    assert_eq!(
        dispatch_device_ipc(true, true, &mut svc, "devices:update-tool", &[Value::Null]).unwrap_err(),
        "Invalid simulator request."
    );
    let mut bad_target = host.clone();
    bad_target["target"] = json!("-oProxyCommand=sh");
    assert_eq!(
        dispatch_device_ipc(true, true, &mut svc, "devices:ssh-save", &[bad_target]).unwrap_err(),
        "Check the SSH host's details and try again."
    );
    let mut bad_id = host.clone();
    bad_id["id"] = json!("local");
    assert_eq!(
        dispatch_device_ipc(true, true, &mut svc, "devices:ssh-save", &[bad_id]).unwrap_err(),
        "Check the SSH host's details and try again."
    );
    let mut bad_port = host.clone();
    bad_port["port"] = json!(70000);
    assert_eq!(
        dispatch_device_ipc(true, true, &mut svc, "devices:ssh-test", &[bad_port]).unwrap_err(),
        "Check the SSH host's details and try again."
    );
    assert_eq!(
        dispatch_device_ipc(true, true, &mut svc, "devices:ssh-remove", &[json!("has space")]).unwrap_err(),
        "A valid device host is required."
    );
    assert!(svc.calls.is_empty());

    dispatch_device_ipc(true, true, &mut svc, "devices:start-host", &[json!("local")]).unwrap();
    let mut update = json!({ "hostId": "ssh-abc123", "tool": "agent" });
    update["extra"] = json!(true);
    dispatch_device_ipc(true, true, &mut svc, "devices:update-tool", &[update]).unwrap();
    dispatch_device_ipc(true, true, &mut svc, "devices:inspect-tools", &[]).unwrap();
    let mut save = host.clone();
    save["extra"] = json!("dropped");
    dispatch_device_ipc(true, true, &mut svc, "devices:ssh-save", &[save]).unwrap();
    dispatch_device_ipc(true, true, &mut svc, "devices:ssh-test", std::slice::from_ref(&host)).unwrap();
    dispatch_device_ipc(true, true, &mut svc, "devices:ssh-remove", &[json!("ssh-abc123")]).unwrap();
    assert_eq!(
        call_names(&svc),
        vec!["startHost", "updateTool", "inspectTools", "saveSshHost", "testSshHost", "removeSshHost"]
    );
    assert_eq!(svc.calls[1].1, json!({ "hostId": "ssh-abc123", "tool": "agent" }));
    assert_eq!(svc.calls[3].1, host, "unknown fields are dropped before the service");
    assert_eq!(svc.calls[4].1, host);
    assert_eq!(svc.calls[5].1, json!("ssh-abc123"));
}
