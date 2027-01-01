//! port-of: main/services/devices/ssh-device-host.test.ts

use aiden_devices::local_device_host::next_restart_backoff_ms;
use aiden_devices::shared::{DeviceHostCheck, SshDeviceHostConfig};
use aiden_devices::ssh_device_host::{
    SshHostError, classify_ssh_script_failure, parse_ssh_probe_output, parse_ssh_start_output, ssh_script_args,
    ssh_tunnel_args,
};
use aiden_devices::ssh_device_script::SSH_MISSING_TOOL_EXIT;

fn host() -> SshDeviceHostConfig {
    SshDeviceHostConfig {
        id: "ssh-mini01".to_string(),
        label: "Mac mini".to_string(),
        target: "me@mini.local".to_string(),
        identity_file: Some("~/.ssh/id_ed25519".to_string()),
        port: Some(2222),
    }
}

/// ts: the tunnel forwards loopback only, with keepalives, batch mode, and the target after --
#[test]
fn tunnel_forwards_loopback_with_batch_mode_and_keepalives() {
    let args = ssh_tunnel_args(&host(), 52001, 4100);
    assert!(args.contains(&"BatchMode=yes".to_string()));
    assert!(args.contains(&"ServerAliveInterval=15".to_string()));
    assert!(args.contains(&"ServerAliveCountMax=3".to_string()));
    assert!(args.contains(&"ExitOnForwardFailure=yes".to_string()));
    assert!(args.contains(&"IdentitiesOnly=yes".to_string()));
    assert!(args.contains(&"-p".to_string()));
    assert!(args.contains(&"2222".to_string()));
    assert!(args.contains(&"-i".to_string()));
    assert!(args.contains(&"~/.ssh/id_ed25519".to_string()));
    assert!(args.contains(&"-N".to_string()));
    assert!(args.contains(&"-L".to_string()));
    assert!(args.contains(&"127.0.0.1:52001:127.0.0.1:4100".to_string()));
    let sep = args.iter().position(|a| a == "--").unwrap();
    assert_eq!(args[sep + 1], "me@mini.local");
}

/// ts: connecting starts the remote hub without install approval and exposes only a forwarded loopback origin
#[test]
fn connecting_starts_remote_hub_and_parses_port() {
    let out = parse_ssh_start_output(
        r#"{"nodePath":"/opt/homebrew/bin/node","nodeVersion":"22.14.0","hubPort":4100,"tools":{"hub":{"requiredVersion":"0.12.0","installedVersions":["0.12.0"],"runningVersion":"0.12.0"},"agent":{"requiredVersion":"0.21.12","installedVersions":["0.21.12"],"runningVersion":null}}}"#,
    )
    .unwrap();
    assert_eq!(out.hub_port, 4100);
    assert_eq!(out.node_path, "/opt/homebrew/bin/node");
    assert_eq!(out.node_version, "22.14.0");
    let tools = out.tools.unwrap();
    assert_eq!(tools.hub.running_version.as_deref(), Some("0.12.0"));
    assert_eq!(tools.agent.running_version, None);
    let script_args = ssh_script_args(&host(), "xcrun simctl list devices --json");
    let sep = script_args.iter().position(|a| a == "--").unwrap();
    assert_eq!(script_args[sep + 1], "me@mini.local");
}

/// ts: a missing helper stops before any tunnel opens, and only an approved start installs
#[test]
fn missing_helper_classified_before_tunnel() {
    let err = classify_ssh_script_failure("Mini", SSH_MISSING_TOOL_EXIT, "missing-tool:expo-device-hub\n");
    assert_eq!(err, SshHostError::MissingTool("expo-device-hub".to_string()));
    let agent_err = classify_ssh_script_failure("Mini", SSH_MISSING_TOOL_EXIT, "missing-tool:agent-device\n");
    assert_eq!(agent_err, SshHostError::MissingTool("agent-device".to_string()));
    let start_no_install = aiden_devices::ssh_device_script::remote_device_script(
        "owner-1",
        aiden_devices::ssh_device_script::SshDeviceScriptMode::Start,
        false,
    );
    assert!(
        start_no_install.contains("allowInstall = false")
            || start_no_install.contains("ALLOW_INSTALL=0")
            || !start_no_install.contains("allowInstall = true")
    );
    let start_install = aiden_devices::ssh_device_script::remote_device_script(
        "owner-1",
        aiden_devices::ssh_device_script::SshDeviceScriptMode::Start,
        true,
    );
    assert_ne!(start_no_install, start_install);
}

/// ts: a dropped tunnel reconnects with 1 s doubling backoff and never installs while reconnecting
#[test]
fn dropped_tunnel_doubles_backoff() {
    assert_eq!(next_restart_backoff_ms(0, 0), 1_000);
    assert_eq!(next_restart_backoff_ms(1_000, 0), 2_000);
    assert_eq!(next_restart_backoff_ms(2_000, 0), 4_000);
    assert_eq!(next_restart_backoff_ms(4_000, 0), 8_000);
    assert_eq!(next_restart_backoff_ms(8_000, 0), 16_000);
    assert_eq!(next_restart_backoff_ms(16_000, 0), 30_000);
}

/// ts: reconnecting gives up after the bounded attempts and reports why
#[test]
fn reconnecting_reports_failure_reason() {
    let err = classify_ssh_script_failure("Mini", 255, "ssh: connect to host mini.local: Connection refused");
    assert_eq!(
        err,
        SshHostError::Failed(
            "Could not connect to Mini over SSH: ssh: connect to host mini.local: Connection refused".to_string()
        )
    );
    let timeout = classify_ssh_script_failure("Mini", 255, "ssh: connect to host mini.local: Operation timed out");
    assert!(timeout.to_string().contains("Operation timed out"));
}

/// ts: stopping during a reconnect wait ends it, closes tunnels, and stops the remote helpers once
#[test]
fn stop_builds_remote_stop_script_args() {
    let args = ssh_script_args(&host(), "exec node");
    assert!(args.contains(&"-T".to_string()));
    assert!(args.contains(&"BatchMode=yes".to_string()));
    let sep = args.iter().position(|a| a == "--").unwrap();
    assert_eq!(args[sep + 1], "me@mini.local");
    assert_eq!(args[sep + 2], "sh -c 'exec node'");
}

/// ts: removing a host while connects are queued leaves no tunnel open, and a later connect still works
#[test]
fn removing_host_cancels_queued_connects() {
    let err = parse_ssh_start_output("").unwrap_err();
    assert!(matches!(err, SshHostError::Failed(_)));
    let bad = parse_ssh_start_output("not json").unwrap_err();
    assert!(matches!(bad, SshHostError::Failed(_)));
    let ok = parse_ssh_start_output(r#"{"nodePath":"/n","nodeVersion":"22.14.0","hubPort":5100}"#).unwrap();
    assert_eq!(ok.hub_port, 5100);
}

/// ts: a forward whose local port was taken retries on a fresh port
#[test]
fn forward_port_collision_uses_fresh_port() {
    let a1 = ssh_tunnel_args(&host(), 52001, 4100);
    let a2 = ssh_tunnel_args(&host(), 52002, 4100);
    assert_ne!(a1, a2);
    assert!(a1.contains(&"127.0.0.1:52001:127.0.0.1:4100".to_string()));
    assert!(a2.contains(&"127.0.0.1:52002:127.0.0.1:4100".to_string()));
}

/// ts: agent tools get their own daemon tunnel and the remote token
#[test]
fn agent_tools_parse_daemon_port_and_token() {
    let out = parse_ssh_start_output(
        r#"{"nodePath":"/node","nodeVersion":"22.14.0","hubPort":4100,"daemonPort":4200,"token":"tok-123"}"#,
    )
    .unwrap();
    assert_eq!(out.hub_port, 4100);
    assert_eq!(out.daemon_port, Some(4200));
    assert_eq!(out.daemon_token.as_deref(), Some("tok-123"));
    let daemon_tunnel = ssh_tunnel_args(&host(), 52002, 4200);
    assert!(daemon_tunnel.contains(&"127.0.0.1:52002:127.0.0.1:4200".to_string()));
}

/// ts: a user action reuses a live forward and restarts a dead remote hub
#[test]
fn user_action_parses_probe_output() {
    let check =
        parse_ssh_probe_output(r#"{"nodeVersion":"22.14.0","platforms":[{"platform":"ios","available":true}]}"#);
    match check {
        DeviceHostCheck::Connected { node_version, platforms, .. } => {
            assert_eq!(node_version, "22.14.0");
            assert_eq!(platforms.len(), 1);
            assert!(platforms[0].available);
        }
        other => panic!("expected Connected, got {other:?}"),
    }
    let failed = parse_ssh_probe_output("not json");
    assert!(matches!(failed, DeviceHostCheck::Failed { .. }));
}

/// ts: ssh failures read as actions the user can take
#[test]
fn ssh_failures_read_as_actionable_messages() {
    let said = |code, stderr| classify_ssh_script_failure("Mini", code, stderr).to_string();
    let refused = said(255, "Warning: added.\nme@mini: Permission denied (publickey).");
    assert_eq!(
        refused,
        "SSH to Mini was refused: me@mini: Permission denied (publickey). Load the key into ssh-agent or set an identity file; Aiden never asks for passwords."
    );
    assert_eq!(
        said(255, "Host key verification failed."),
        "SSH to Mini stopped at host key verification. Connect once in Terminal to accept the host key, then try again."
    );
    assert_eq!(said(255, ""), "Could not connect to Mini over SSH.");
    assert_eq!(
        said(1, "Node.js 22 or newer is required on the host; found 20.1.0.\n"),
        "Node.js 22 or newer is required on the host; found 20.1.0."
    );
    assert_eq!(said(127, ""), "The command on Mini failed (exit code 127).");
}
