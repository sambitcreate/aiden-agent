//! port-of: renderer/shared/device-ssh-hosts.test.ts

use aiden_devices::shared::device_ssh_hosts::{
    DeviceHostCheck, DeviceToolVersion, SshDeviceHostConfig, SshDeviceHostDraft, describe_device_host_check,
    device_tool_install_message, parse_device_host_check, parse_ssh_device_host_configs, ssh_device_host_draft,
    tool_needs_update, update_ssh_device_hosts, validate_ssh_device_host_draft,
};
use aiden_devices::shared::devices::parse_device_service_state;
use serde_json::json;

fn draft() -> SshDeviceHostDraft {
    SshDeviceHostDraft {
        id: "ssh-abc123".to_string(),
        label: "Mac mini".to_string(),
        target: "me@mini.local".to_string(),
        identity_file: String::new(),
        port: String::new(),
    }
}

/// ts: a valid draft trims fields, falls back to the target as its name, and drops empty options
#[test]
fn valid_draft_trims_and_falls_back() {
    let mut d = draft();
    d.label = "  ".to_string();
    d.target = " build-mac ".to_string();
    d.port = " 2222 ".to_string();
    assert_eq!(
        validate_ssh_device_host_draft(&d).unwrap(),
        SshDeviceHostConfig {
            id: "ssh-abc123".to_string(),
            label: "build-mac".to_string(),
            target: "build-mac".to_string(),
            identity_file: None,
            port: Some(2222),
        }
    );

    let mut d2 = draft();
    d2.identity_file = " ~/.ssh/id_ed25519 ".to_string();
    assert_eq!(
        validate_ssh_device_host_draft(&d2).unwrap(),
        SshDeviceHostConfig {
            id: "ssh-abc123".to_string(),
            label: "Mac mini".to_string(),
            target: "me@mini.local".to_string(),
            identity_file: Some("~/.ssh/id_ed25519".to_string()),
            port: None,
        }
    );
}

/// ts: each invalid field gets its own message, and a dash-led target can never become an ssh option
#[test]
fn invalid_fields_get_own_messages() {
    let mut d = draft();
    d.target = "-oProxyCommand=touch /tmp/x".to_string();
    d.identity_file = "id_rsa".to_string();
    d.port = "70000".to_string();
    let errs = validate_ssh_device_host_draft(&d).unwrap_err();
    assert!(errs.target.as_deref().unwrap().contains("not starting with a dash"));
    assert!(errs.identity_file.as_deref().unwrap().contains("absolute path"));
    assert!(errs.port.as_deref().unwrap().contains("1 to 65535"));

    let mut empty = draft();
    empty.target = String::new();
    assert!(
        validate_ssh_device_host_draft(&empty).unwrap_err().target.as_deref().unwrap().contains("alias or user@host")
    );

    let mut spaced = draft();
    spaced.target = "me@host name".to_string();
    assert!(validate_ssh_device_host_draft(&spaced).unwrap_err().target.is_some());

    let mut ctrl = draft();
    ctrl.label = "a\u{0007}b".to_string();
    assert!(validate_ssh_device_host_draft(&ctrl).unwrap_err().label.is_some());

    let mut bad_port = draft();
    bad_port.port = "22a".to_string();
    assert!(validate_ssh_device_host_draft(&bad_port).unwrap_err().port.is_some());

    let mut local_id = draft();
    local_id.id = "local".to_string();
    assert!(validate_ssh_device_host_draft(&local_id).is_err());
}

/// ts: drafts round-trip through the editor shape
#[test]
fn drafts_round_trip() {
    let host = SshDeviceHostConfig {
        id: "ssh-abc123".to_string(),
        label: "Mini".to_string(),
        target: "mini".to_string(),
        port: Some(22),
        identity_file: Some("/k".to_string()),
    };
    assert_eq!(validate_ssh_device_host_draft(&ssh_device_host_draft(&host)).unwrap(), host);
}

/// ts: stored host lists fail closed on duplicates, bad entries, and untrimmed labels
#[test]
fn stored_host_lists_fail_closed() {
    let host = json!({ "id": "ssh-abc123", "label": "Mini", "target": "mini" });
    let parsed = parse_ssh_device_host_configs(&json!([host])).unwrap();
    assert_eq!(parsed.len(), 1);
    assert!(parse_ssh_device_host_configs(&json!([host, host])).is_none());
    assert!(
        parse_ssh_device_host_configs(&json!([{ "id": "ssh-abc123", "label": " Mini ", "target": "mini" }])).is_none()
    );
    assert!(
        parse_ssh_device_host_configs(
            &json!([{ "id": "ssh-abc123", "label": "Mini", "target": "mini", "port": "22" }])
        )
        .is_none()
    );
    assert!(parse_ssh_device_host_configs(&json!("nope")).is_none());
}

/// ts: adding, editing, and removing hosts keeps ids and refuses a second entry for one destination
#[test]
fn update_ssh_hosts_keeps_ids_and_refuses_duplicate_destination() {
    let a = SshDeviceHostConfig {
        id: "ssh-aaaaaa".to_string(),
        label: "A".to_string(),
        target: "a".to_string(),
        identity_file: None,
        port: None,
    };
    let b = SshDeviceHostConfig {
        id: "ssh-bbbbbb".to_string(),
        label: "B".to_string(),
        target: "b".to_string(),
        identity_file: None,
        port: Some(2200),
    };
    let added = update_ssh_device_hosts(std::slice::from_ref(&a), b.clone(), false).unwrap();
    assert_eq!(added, vec![a.clone(), b.clone()]);

    let mut b_edited = b.clone();
    b_edited.label = "Build".to_string();
    assert_eq!(update_ssh_device_hosts(&added, b_edited.clone(), false).unwrap(), vec![a.clone(), b_edited]);

    let mut dup = b.clone();
    dup.id = "ssh-cccccc".to_string();
    let err = update_ssh_device_hosts(&added, dup, false).unwrap_err();
    assert!(err.contains("already uses this destination"));

    let mut diff_port = b.clone();
    diff_port.id = "ssh-cccccc".to_string();
    diff_port.port = Some(2201);
    assert_eq!(update_ssh_device_hosts(&added, diff_port, false).unwrap().len(), 3);

    assert_eq!(update_ssh_device_hosts(&added, a, true).unwrap(), vec![b]);
}

/// ts: install progress is worded as an update only when an older version is on the host
#[test]
fn install_progress_worded_as_update_only_when_older_present() {
    let tool = DeviceToolVersion {
        required_version: "0.12.0".to_string(),
        installed_versions: vec!["0.9.0".to_string(), "0.11.2".to_string()],
        running_version: None,
    };
    assert_eq!(
        device_tool_install_message("the device hub", Some(&tool)),
        "Updating the device hub from 0.11.2 to 0.12.0\u{2026}"
    );
    assert!(tool_needs_update(Some(&tool)));

    let fresh = DeviceToolVersion { installed_versions: vec![], ..tool.clone() };
    assert_eq!(device_tool_install_message("the device hub", Some(&fresh)), "Installing the device hub 0.12.0\u{2026}");
    assert!(!tool_needs_update(Some(&fresh)));

    let current = DeviceToolVersion { installed_versions: vec!["0.11.2".to_string(), "0.12.0".to_string()], ..tool };
    assert!(!tool_needs_update(Some(&current)));
    assert_eq!(device_tool_install_message("agent tools", None), "Installing agent tools\u{2026}");
}

/// ts: connection checks parse fail-closed and read as one line
#[test]
fn connection_checks_parse_and_describe() {
    let connected = parse_device_host_check(&json!({
        "status": "connected",
        "nodeVersion": "22.12.0",
        "platforms": [{ "platform": "ios", "available": false, "reason": "Xcode was not found on the host." }],
        "tools": {
            "hub": { "requiredVersion": "0.12.0", "installedVersions": [], "runningVersion": null },
            "agent": { "requiredVersion": "0.21.12", "installedVersions": [], "runningVersion": null }
        }
    }))
    .unwrap();
    assert_eq!(describe_device_host_check(&connected), "Connected. Node 22.12.0. Xcode was not found on the host.");
    assert!(
        parse_device_host_check(&json!({
            "status": "connected",
            "nodeVersion": "22",
            "platforms": [{ "platform": "android" }]
        }))
        .is_none()
    );
    assert!(parse_device_host_check(&json!({ "status": "failed", "error": "" })).is_none());
    assert_eq!(parse_device_host_check(&json!({ "status": "local" })), Some(DeviceHostCheck::Local));
    assert!(describe_device_host_check(&DeviceHostCheck::Local).contains("is this Mac"));
}

/// ts: service state carries SSH hosts and per-host tool versions, and rejects malformed ones
#[test]
fn service_state_carries_ssh_hosts_and_tool_versions() {
    let base = json!({
        "hostStatus": "ready",
        "hostStatuses": { "local": { "status": "ready" } },
        "hosts": [
            {
                "id": "local",
                "kind": "local",
                "name": "This Mac",
                "status": "ready",
                "tools": {
                    "hub": { "requiredVersion": "0.12.0", "installedVersions": ["0.12.0"], "runningVersion": "0.12.0" },
                    "agent": { "requiredVersion": "0.21.12", "installedVersions": [], "runningVersion": null }
                }
            },
            { "id": "ssh-abc123", "kind": "ssh", "name": "Mini", "status": "stopped", "toolInspectionError": "Could not check." }
        ],
        "consent": { "streaming": true, "agentAccess": false, "peerSharing": false },
        "devices": [],
        "sessions": [],
        "toolVersions": { "hub": "0.12.0", "agent": "0.21.12" },
        "sshHosts": [{ "id": "ssh-abc123", "label": "Mini", "target": "mini" }]
    });
    let parsed = parse_device_service_state(&base).unwrap();
    assert_eq!(parsed.hosts[0].tools.as_ref().unwrap().hub.running_version.as_deref(), Some("0.12.0"));
    assert_eq!(parsed.hosts[1].tool_inspection_error.as_deref(), Some("Could not check."));
    assert_eq!(parsed.ssh_hosts.as_ref().unwrap().len(), 1);

    let mut bad_ssh = base.clone();
    bad_ssh["sshHosts"] = json!([{ "id": "local", "label": "x", "target": "x" }]);
    assert!(parse_device_service_state(&bad_ssh).is_none());

    let mut bad_tools = base;
    bad_tools["hosts"][0]["tools"] = json!({ "hub": { "requiredVersion": "../x" } });
    assert!(parse_device_service_state(&bad_tools).is_none());
}
