//! Detects an SSH target that resolves to this Mac.
//! Port of `main/services/devices/local-ssh-target.ts`.

use std::collections::{HashMap, HashSet};
use std::net::IpAddr;

use crate::shared::SshDeviceHostConfig;

pub trait LocalSshTargetDeps {
    fn ssh_config(&mut self, args: &[String]) -> Option<String>;
    fn lookup(&mut self, hostname: &str) -> Result<Vec<String>, String>;
    fn local_addresses(&self) -> HashSet<String>;
}

/// The `ssh -G` arguments for one host entry.
pub fn ssh_config_args(target: &str, port: Option<u16>, identity_file: Option<&str>) -> Vec<String> {
    let mut args = vec!["-G".to_string()];
    if let Some(p) = port {
        args.push("-p".to_string());
        args.push(p.to_string());
    }
    if let Some(id) = identity_file
        && !id.is_empty()
    {
        args.push("-i".to_string());
        args.push(id.to_string());
    }
    args.push("--".to_string());
    args.push(target.to_string());
    args
}

pub fn ssh_config_args_for(host: &SshDeviceHostConfig) -> Vec<String> {
    ssh_config_args(&host.target, host.port, host.identity_file.as_deref())
}

/// `ssh -G` prints one `key value` pair per line, with lower-case keys.
pub fn parse_ssh_config_output(stdout: &str) -> HashMap<String, String> {
    let mut config = HashMap::new();
    for line in stdout.lines() {
        let Some(sep) = line.find(' ') else {
            continue;
        };
        if sep == 0 {
            continue;
        }
        let key = line[..sep].to_ascii_lowercase();
        config.entry(key).or_insert_with(|| line[sep + 1..].trim().to_string());
    }
    config
}

fn is_loopback(address: &str) -> bool {
    address == "::1" || address.starts_with("127.")
}

pub fn is_local_ssh_target<D: LocalSshTargetDeps>(
    target: &str,
    port: Option<u16>,
    identity_file: Option<&str>,
    deps: &mut D,
) -> bool {
    let args = ssh_config_args(target, port, identity_file);
    let Some(stdout) = deps.ssh_config(&args) else {
        return false;
    };
    let config = parse_ssh_config_output(&stdout);
    if config.get("port").map(String::as_str) != Some("22") {
        return false;
    }
    for key in ["proxycommand", "proxyjump"] {
        if let Some(val) = config.get(key)
            && val != "none"
        {
            return false;
        }
    }
    let Some(raw_host) = config.get("hostname") else {
        return false;
    };
    let hostname = raw_host.strip_prefix('[').unwrap_or(raw_host).strip_suffix(']').unwrap_or(raw_host);
    if hostname.is_empty() {
        return false;
    }
    let addresses = if hostname.parse::<IpAddr>().is_ok() {
        vec![hostname.to_string()]
    } else {
        deps.lookup(hostname).unwrap_or_default()
    };
    let local = deps.local_addresses();
    !addresses.is_empty() && addresses.iter().all(|addr| local.contains(addr) || is_loopback(addr))
}
