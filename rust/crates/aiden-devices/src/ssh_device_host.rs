//! SSH device host argv builders, probe/start/tunnel parsing, and missing-tool classification.
//! Port of `main/services/devices/ssh-device-host.ts`.

use crate::shared::{
    DeviceHostCheck, DeviceToolVersions, SshDeviceHostConfig, parse_device_host_check, parse_device_tool_versions,
};
use crate::ssh_device_script::{SSH_MISSING_TOOL_EXIT, SSH_MISSING_TOOL_PREFIX, quote_remote_arg};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SshHostError {
    MissingTool(String),
    LocalTarget,
    Failed(String),
}

impl std::fmt::Display for SshHostError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingTool(tool) => write!(f, "Missing helper on SSH host: {tool}"),
            Self::LocalTarget => {
                write!(f, "This target is this Mac. Its simulators already appear under This Mac.")
            }
            Self::Failed(msg) => write!(f, "{msg}"),
        }
    }
}

/// Non-interactive SSH base arguments (never prompts for password, batches auth, target after `--`).
pub fn ssh_base_args(host: &SshDeviceHostConfig) -> Vec<String> {
    let mut args = vec![
        "-o".to_string(),
        "BatchMode=yes".to_string(),
        "-o".to_string(),
        "ConnectTimeout=15".to_string(),
        "-o".to_string(),
        "ServerAliveInterval=15".to_string(),
        "-o".to_string(),
        "ServerAliveCountMax=3".to_string(),
        "-o".to_string(),
        "ExitOnForwardFailure=yes".to_string(),
    ];
    if let Some(port) = host.port {
        args.push("-p".to_string());
        args.push(port.to_string());
    }
    if let Some(ref id) = host.identity_file
        && !id.is_empty()
    {
        args.push("-i".to_string());
        args.push(id.clone());
        args.push("-o".to_string());
        args.push("IdentitiesOnly=yes".to_string());
    }
    args
}

/// Builds the `-L 127.0.0.1:<local>:127.0.0.1:<remote>` tunnel argv for forwarding the remote hub or agent daemon.
pub fn ssh_tunnel_args(host: &SshDeviceHostConfig, local_port: u16, remote_port: u16) -> Vec<String> {
    let mut args = ssh_base_args(host);
    args.push("-N".to_string());
    args.push("-T".to_string());
    args.push("-L".to_string());
    args.push(format!("127.0.0.1:{local_port}:127.0.0.1:{remote_port}"));
    args.push("--".to_string());
    args.push(host.target.clone());
    args
}

/// Builds the remote `sh -c '<script>'` ssh invocation argv.
pub fn ssh_script_args(host: &SshDeviceHostConfig, remote_sh_command: &str) -> Vec<String> {
    let mut args = ssh_base_args(host);
    args.push("-T".to_string());
    args.push("--".to_string());
    args.push(host.target.clone());
    args.push(format!("sh -c {}", quote_remote_arg(remote_sh_command)));
    args
}

/// `SSH_CONNECTION_FAILED`: ssh's own exit code.
const SSH_CONNECTION_FAILED: i32 = 255;

/// Turns a failed ssh invocation into the sentence Settings and the Simulator tab show
/// (`sshFailureMessage`).
fn ssh_failure_message(label: &str, code: i32, stderr: &str) -> String {
    let detail = stderr.lines().map(str::trim).rfind(|line| !line.is_empty()).unwrap_or_default();
    let lower = stderr.to_lowercase();
    if code == SSH_CONNECTION_FAILED && lower.contains("permission denied") {
        format!(
            "SSH to {label} was refused: {detail} Load the key into ssh-agent or set an identity file; Aiden never asks for passwords."
        )
    } else if code == SSH_CONNECTION_FAILED && lower.contains("host key verification failed") {
        format!(
            "SSH to {label} stopped at host key verification. Connect once in Terminal to accept the host key, then try again."
        )
    } else if code == SSH_CONNECTION_FAILED && detail.is_empty() {
        format!("Could not connect to {label} over SSH.")
    } else if code == SSH_CONNECTION_FAILED {
        format!("Could not connect to {label} over SSH: {detail}")
    } else if detail.is_empty() {
        format!("The command on {label} failed (exit code {code}).")
    } else {
        detail.to_owned()
    }
}

/// Classifies an SSH bootstrap exit code + stderr into `MissingTool` or an actionable message about
/// the host named `label`.
pub fn classify_ssh_script_failure(label: &str, code: i32, stderr: &str) -> SshHostError {
    if code == SSH_MISSING_TOOL_EXIT {
        for line in stderr.lines() {
            let trimmed = line.trim();
            if let Some(tool) = trimmed.strip_prefix(SSH_MISSING_TOOL_PREFIX) {
                return SshHostError::MissingTool(tool.trim().to_string());
            }
        }
    }
    SshHostError::Failed(ssh_failure_message(label, code, stderr))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshStartOutput {
    pub node_path: String,
    pub node_version: String,
    pub hub_port: u16,
    pub daemon_port: Option<u16>,
    pub daemon_token: Option<String>,
    pub tools: Option<DeviceToolVersions>,
}

/// Parses the single JSON line printed by `remote_device_script(..., Start | AgentStart)`.
pub fn parse_ssh_start_output(stdout: &str) -> Result<SshStartOutput, SshHostError> {
    let line = stdout
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .ok_or_else(|| SshHostError::Failed("SSH host returned no output.".to_string()))?;
    let val: serde_json::Value =
        serde_json::from_str(line).map_err(|_| SshHostError::Failed("SSH host returned invalid JSON.".to_string()))?;
    let obj = val.as_object().ok_or_else(|| SshHostError::Failed("SSH host returned invalid JSON.".to_string()))?;
    let node_path = obj.get("nodePath").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let node_version = obj.get("nodeVersion").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let hub_port = obj
        .get("hubPort")
        .and_then(|v| v.as_u64())
        .and_then(|p| u16::try_from(p).ok())
        .ok_or_else(|| SshHostError::Failed("SSH host did not report a hub port.".to_string()))?;
    let daemon_port = obj.get("daemonPort").and_then(|v| v.as_u64()).and_then(|p| u16::try_from(p).ok());
    let daemon_token = obj.get("token").and_then(|v| v.as_str()).map(String::from);
    let tools = obj.get("tools").and_then(parse_device_tool_versions);
    Ok(SshStartOutput { node_path, node_version, hub_port, daemon_port, daemon_token, tools })
}

/// Parses the single JSON line printed by `remote_device_script(..., Probe)`.
pub fn parse_ssh_probe_output(stdout: &str) -> DeviceHostCheck {
    let Some(line) = stdout.lines().rev().find(|l| !l.trim().is_empty()) else {
        return DeviceHostCheck::Failed { error: "SSH host returned no probe output.".to_string() };
    };
    let Ok(mut val) = serde_json::from_str::<serde_json::Value>(line) else {
        return DeviceHostCheck::Failed { error: "SSH host returned invalid probe output.".to_string() };
    };
    if let Some(obj) = val.as_object_mut() {
        obj.insert("status".to_string(), serde_json::Value::String("connected".to_string()));
    }
    parse_device_host_check(&val).unwrap_or_else(|| DeviceHostCheck::Failed {
        error: "SSH host returned an unsupported probe response.".to_string(),
    })
}
