//! Persistence for SSH device hosts and per-host helper install approvals.
//! Port of `main/services/devices/ssh-host-store.ts`.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::shared::{SshDeviceHostConfig, parse_ssh_device_host_configs};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SshHostToolConsent {
    pub hub: bool,
    pub agent: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredSshHosts {
    pub hosts: Vec<SshDeviceHostConfig>,
    pub tool_consent: BTreeMap<String, SshHostToolConsent>,
}

pub fn ssh_hosts_path(base_dir: &Path) -> PathBuf {
    base_dir.join("ssh-hosts.json")
}

/// Fails closed: an unreadable or invalid file is treated as no hosts, never as partial ones.
pub fn parse_stored_ssh_hosts(text: &str) -> StoredSshHosts {
    let Ok(value) = serde_json::from_str::<Value>(text) else {
        return StoredSshHosts::default();
    };
    let Some(obj) = value.as_object() else {
        return StoredSshHosts::default();
    };
    if obj.get("version").and_then(Value::as_u64) != Some(1) {
        return StoredSshHosts::default();
    }
    let Some(hosts_val) = obj.get("hosts") else {
        return StoredSshHosts::default();
    };
    let Some(hosts) = parse_ssh_device_host_configs(hosts_val) else {
        return StoredSshHosts::default();
    };
    let mut tool_consent = BTreeMap::new();
    let consent_obj = obj.get("toolConsent").and_then(Value::as_object);
    if let Some(consent_map) = consent_obj {
        for host in &hosts {
            let Some(entry) = consent_map.get(&host.id).and_then(Value::as_object) else {
                continue;
            };
            let hub = entry.get("hub").and_then(Value::as_bool) == Some(true);
            let agent = hub && entry.get("agent").and_then(Value::as_bool) == Some(true);
            tool_consent.insert(host.id.clone(), SshHostToolConsent { hub, agent });
        }
    }
    StoredSshHosts { hosts, tool_consent }
}

pub fn read_ssh_hosts(base_dir: &Path) -> StoredSshHosts {
    let text = fs::read_to_string(ssh_hosts_path(base_dir)).unwrap_or_default();
    parse_stored_ssh_hosts(&text)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PersistedSshHosts<'a> {
    version: u32,
    hosts: &'a [SshDeviceHostConfig],
    tool_consent: BTreeMap<String, SshHostToolConsent>,
}

pub fn write_ssh_hosts(base_dir: &Path, stored: &StoredSshHosts) -> std::io::Result<()> {
    fs::create_dir_all(base_dir)?;
    let ids: HashSet<&str> = stored.hosts.iter().map(|h| h.id.as_str()).collect();
    let tool_consent: BTreeMap<String, SshHostToolConsent> = stored
        .tool_consent
        .iter()
        .filter(|(id, _)| ids.contains(id.as_str()))
        .map(|(id, consent)| (id.clone(), *consent))
        .collect();
    let payload = PersistedSshHosts { version: 1, hosts: &stored.hosts, tool_consent };
    let mut json =
        serde_json::to_string_pretty(&payload).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    json.push('\n');
    let path = ssh_hosts_path(base_dir);
    let tmp = base_dir.join(format!(".ssh-hosts.{}.{}.tmp", std::process::id(), uuid::Uuid::new_v4()));
    fs::write(&tmp, json.as_bytes())?;
    fs::rename(&tmp, &path)?;
    Ok(())
}
