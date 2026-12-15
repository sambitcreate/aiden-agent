//! Central simulator & device service: consent persistence, multi-host registry (local, peer, SSH),
//! Android AVD/emulator listing, sessions, reveal notifications, and Remote/mobile sharing policy.
//! Port of `main/services/devices/device-service.ts`.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::android_device_actions::is_emulator_serial;
use crate::device_toolchain::{AGENT_DEVICE, DEVICE_HUB};
use crate::shared::{
    DeviceConsent, DeviceConsentKind, DeviceHostInfo, DeviceHostKind, DeviceHostState, DeviceHostStatus, DeviceKind,
    DevicePlatform, DevicePlatformAvailability, DeviceServiceState, DeviceSession, DeviceSessionOpenedBy,
    DeviceSummary, LOCAL_DEVICE_HOST_ID, SshDeviceHostConfig, ToolVersionSummary, update_ssh_device_hosts,
};
use crate::ssh_host_store::{SshHostToolConsent, StoredSshHosts, read_ssh_hosts, write_ssh_hosts};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedConsent {
    version: u32,
    streaming: bool,
    agent_access: bool,
    peer_sharing: bool,
    #[serde(default)]
    mobile_sharing: bool,
}

pub fn consent_file_path(base_dir: &Path) -> PathBuf {
    base_dir.join("consent.json")
}

pub fn read_device_consent(base_dir: &Path) -> DeviceConsent {
    let Ok(text) = fs::read_to_string(consent_file_path(base_dir)) else {
        return DeviceConsent::default();
    };
    let Ok(parsed) = serde_json::from_str::<PersistedConsent>(&text) else {
        return DeviceConsent::default();
    };
    if parsed.version != 1 {
        return DeviceConsent::default();
    }
    let streaming = parsed.streaming;
    DeviceConsent {
        streaming,
        agent_access: streaming && parsed.agent_access,
        peer_sharing: streaming && parsed.peer_sharing,
        mobile_sharing: streaming && parsed.mobile_sharing,
    }
}

pub fn write_device_consent(base_dir: &Path, consent: &DeviceConsent) -> std::io::Result<()> {
    fs::create_dir_all(base_dir)?;
    let persisted = PersistedConsent {
        version: 1,
        streaming: consent.streaming,
        agent_access: consent.streaming && consent.agent_access,
        peer_sharing: consent.streaming && consent.peer_sharing,
        mobile_sharing: consent.streaming && consent.mobile_sharing,
    };
    let mut json = serde_json::to_string_pretty(&persisted)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    json.push('\n');
    let tmp = base_dir.join(format!(".consent.{}.{}.tmp", std::process::id(), uuid::Uuid::new_v4()));
    fs::write(&tmp, json.as_bytes())?;
    fs::rename(&tmp, consent_file_path(base_dir))?;
    Ok(())
}

/// Classifies emulator/simulator boot failure stderr into T3's failure codes.
pub fn classify_boot_failure(stderr: &str) -> String {
    let lower = stderr.to_ascii_lowercase();
    if lower.contains("not enough") || lower.contains("insufficient") || lower.contains("no space left") {
        "disk_space".to_string()
    } else if lower.contains("timed out") || lower.contains("timeout") {
        "timeout".to_string()
    } else {
        "launch_failed".to_string()
    }
}

/// Parses hub `/vendor/serve-emu/api/devices` JSON into Android `DeviceSummary` items
/// (running emulators + stopped AVDs, excluding physical USB phones).
pub fn parse_android_hub_devices(host_id: &str, payload: &Value) -> Vec<DeviceSummary> {
    let mut out = Vec::new();
    let mut booted_avds = HashSet::new();

    if let Some(running) = payload.get("devices").and_then(Value::as_array) {
        for item in running {
            let Some(obj) = item.as_object() else {
                continue;
            };
            let Some(serial) = obj.get("serial").or_else(|| obj.get("id")).and_then(Value::as_str) else {
                continue;
            };
            if !is_emulator_serial(serial) {
                // Physical Android phones are excluded.
                continue;
            }
            let avd_name = obj.get("avdName").or_else(|| obj.get("name")).and_then(Value::as_str).unwrap_or(serial);
            booted_avds.insert(avd_name.to_string());
            let version = obj
                .get("version")
                .or_else(|| obj.get("androidVersion"))
                .and_then(Value::as_str)
                .unwrap_or("Android")
                .to_string();
            out.push(DeviceSummary {
                host_id: host_id.to_string(),
                id: serial.to_string(),
                name: avd_name.to_string(),
                platform: DevicePlatform::Android,
                version,
                booted: true,
                kind: DeviceKind::Other,
            });
        }
    }

    if let Some(avds) = payload.get("avds").and_then(Value::as_array) {
        for item in avds {
            let (name, version) = match item {
                Value::String(s) => (s.as_str(), "Android".to_string()),
                Value::Object(obj) => {
                    let Some(n) = obj.get("name").and_then(Value::as_str) else {
                        continue;
                    };
                    let v = obj.get("version").and_then(Value::as_str).unwrap_or("Android").to_string();
                    (n, v)
                }
                _ => continue,
            };
            if booted_avds.contains(name) {
                continue;
            }
            out.push(DeviceSummary {
                host_id: host_id.to_string(),
                id: name.to_string(),
                name: name.to_string(),
                platform: DevicePlatform::Android,
                version,
                booted: false,
                kind: DeviceKind::Other,
            });
        }
    }

    out
}

/// Core state container for `DeviceService`, used directly by desktop wiring, Remote `/simulators`,
/// and parity tests.
pub struct DeviceServiceCore {
    pub base_dir: PathBuf,
    pub consent: DeviceConsent,
    pub local_status: DeviceHostStatus,
    pub local_detail: Option<String>,
    pub local_platforms: Vec<DevicePlatformAvailability>,
    pub ssh_store: StoredSshHosts,
    pub ssh_statuses: BTreeMap<String, DeviceHostState>,
    pub peer_hosts: Vec<(String, String, DeviceHostState)>,
    pub devices: Vec<DeviceSummary>,
    pub sessions: Vec<DeviceSession>,
    pub unavailable_reason: Option<String>,
    pub consent_generation: u64,
    #[allow(clippy::type_complexity)]
    reveal_listeners: Vec<Box<dyn FnMut(&str, Option<(&str, &str)>)>>,
}

impl DeviceServiceCore {
    pub fn load(base_dir: PathBuf, enabled: bool) -> Self {
        let consent = read_device_consent(&base_dir);
        let ssh_store = read_ssh_hosts(&base_dir);
        let mut ssh_statuses = BTreeMap::new();
        for h in &ssh_store.hosts {
            ssh_statuses.insert(h.id.clone(), DeviceHostState { status: DeviceHostStatus::Stopped, detail: None });
        }
        let local_status = if !enabled {
            DeviceHostStatus::Disabled
        } else if !consent.streaming {
            DeviceHostStatus::NeedsConsent
        } else {
            DeviceHostStatus::Stopped
        };
        Self {
            base_dir,
            consent,
            local_status,
            local_detail: None,
            local_platforms: Vec::new(),
            ssh_store,
            ssh_statuses,
            peer_hosts: Vec::new(),
            devices: Vec::new(),
            sessions: Vec::new(),
            unavailable_reason: None,
            consent_generation: 0,
            reveal_listeners: Vec::new(),
        }
    }

    pub fn snapshot(&self) -> DeviceServiceState {
        let mut host_statuses = BTreeMap::new();
        host_statuses.insert(
            LOCAL_DEVICE_HOST_ID.to_string(),
            DeviceHostState { status: self.local_status, detail: self.local_detail.clone() },
        );
        let mut hosts = vec![DeviceHostInfo {
            id: LOCAL_DEVICE_HOST_ID.to_string(),
            kind: DeviceHostKind::Local,
            name: "This Mac".to_string(),
            status: self.local_status,
            detail: self.local_detail.clone(),
            tools: None,
            tool_inspection_error: None,
            platforms: if self.local_platforms.is_empty() { None } else { Some(self.local_platforms.clone()) },
        }];

        for ssh in &self.ssh_store.hosts {
            let st = self
                .ssh_statuses
                .get(&ssh.id)
                .cloned()
                .unwrap_or(DeviceHostState { status: DeviceHostStatus::Stopped, detail: None });
            host_statuses.insert(ssh.id.clone(), st.clone());
            hosts.push(DeviceHostInfo {
                id: ssh.id.clone(),
                kind: DeviceHostKind::Ssh,
                name: ssh.label.clone(),
                status: st.status,
                detail: st.detail,
                tools: None,
                tool_inspection_error: None,
                platforms: None,
            });
        }

        for (id, name, st) in &self.peer_hosts {
            host_statuses.insert(id.clone(), st.clone());
            hosts.push(DeviceHostInfo {
                id: id.clone(),
                kind: DeviceHostKind::Peer,
                name: name.clone(),
                status: st.status,
                detail: st.detail.clone(),
                tools: None,
                tool_inspection_error: None,
                platforms: None,
            });
        }

        DeviceServiceState {
            host_status: self.local_status,
            host_statuses,
            hosts,
            consent: self.consent.clone(),
            devices: self.devices.clone(),
            sessions: self.sessions.clone(),
            tool_versions: ToolVersionSummary {
                hub: DEVICE_HUB.version.to_string(),
                agent: AGENT_DEVICE.version.to_string(),
            },
            unavailable_reason: self.unavailable_reason.clone(),
            ssh_hosts: Some(self.ssh_store.hosts.clone()),
        }
    }

    pub fn grant_consent(&mut self, kind: DeviceConsentKind) -> Result<DeviceServiceState, String> {
        self.consent_generation += 1;
        match kind {
            DeviceConsentKind::Streaming => {
                self.consent.streaming = true;
                if self.local_status == DeviceHostStatus::NeedsConsent {
                    self.local_status = DeviceHostStatus::Stopped;
                }
            }
            DeviceConsentKind::AgentAccess => {
                if !self.consent.streaming {
                    return Err("Enable simulator streaming first.".to_string());
                }
                self.consent.agent_access = true;
            }
            DeviceConsentKind::PeerSharing => {
                if !self.consent.streaming {
                    return Err("Enable simulator streaming first.".to_string());
                }
                self.consent.peer_sharing = true;
            }
            DeviceConsentKind::MobileSharing => {
                if !self.consent.streaming {
                    return Err("Enable simulator streaming first.".to_string());
                }
                self.consent.mobile_sharing = true;
            }
        }
        write_device_consent(&self.base_dir, &self.consent).map_err(|e| e.to_string())?;
        Ok(self.snapshot())
    }

    pub fn revoke_consent(&mut self, kind: DeviceConsentKind) -> Result<DeviceServiceState, String> {
        self.consent_generation += 1;
        match kind {
            DeviceConsentKind::Streaming => {
                self.consent = DeviceConsent::default();
                self.local_status = DeviceHostStatus::NeedsConsent;
                self.devices.clear();
                self.sessions.clear();
                self.peer_hosts.clear();
                self.ssh_store.tool_consent.clear();
                for st in self.ssh_statuses.values_mut() {
                    st.status = DeviceHostStatus::Stopped;
                    st.detail = None;
                }
                drop(write_ssh_hosts(&self.base_dir, &self.ssh_store));
            }
            DeviceConsentKind::AgentAccess => {
                self.consent.agent_access = false;
            }
            DeviceConsentKind::PeerSharing => {
                self.consent.peer_sharing = false;
            }
            DeviceConsentKind::MobileSharing => {
                self.consent.mobile_sharing = false;
            }
        }
        write_device_consent(&self.base_dir, &self.consent).map_err(|e| e.to_string())?;
        Ok(self.snapshot())
    }

    pub fn open_session(
        &mut self,
        chat_id: &str,
        host_id: &str,
        device_id: &str,
        opened_by: DeviceSessionOpenedBy,
    ) -> DeviceSession {
        if let Some(existing) =
            self.sessions.iter().find(|s| s.chat_id == chat_id && s.host_id == host_id && s.device_id == device_id)
        {
            return existing.clone();
        }
        let session = DeviceSession {
            chat_id: chat_id.to_string(),
            host_id: host_id.to_string(),
            device_id: device_id.to_string(),
            opened_by,
        };
        self.sessions.push(session.clone());
        session
    }

    pub fn close_session(&mut self, chat_id: &str, host_id: &str, device_id: &str) {
        self.sessions.retain(|s| !(s.chat_id == chat_id && s.host_id == host_id && s.device_id == device_id));
    }

    pub fn close_chat_sessions(&mut self, chat_id: &str) {
        self.sessions.retain(|s| s.chat_id != chat_id);
    }

    pub fn save_ssh_host(&mut self, config: SshDeviceHostConfig) -> Result<DeviceServiceState, String> {
        let updated = update_ssh_device_hosts(&self.ssh_store.hosts, config.clone(), false)?;
        self.ssh_store.hosts = updated;
        self.ssh_statuses
            .entry(config.id)
            .or_insert(DeviceHostState { status: DeviceHostStatus::Stopped, detail: None });
        write_ssh_hosts(&self.base_dir, &self.ssh_store).map_err(|e| e.to_string())?;
        Ok(self.snapshot())
    }

    pub fn remove_ssh_host(&mut self, host_id: &str) -> Result<DeviceServiceState, String> {
        self.ssh_store.hosts.retain(|h| h.id != host_id);
        self.ssh_store.tool_consent.remove(host_id);
        self.ssh_statuses.remove(host_id);
        self.devices.retain(|d| d.host_id != host_id);
        self.sessions.retain(|s| s.host_id != host_id);
        write_ssh_hosts(&self.base_dir, &self.ssh_store).map_err(|e| e.to_string())?;
        Ok(self.snapshot())
    }

    pub fn approve_ssh_tools(&mut self, host_id: &str, hub: bool, agent: bool) -> Result<(), String> {
        self.ssh_store.tool_consent.insert(host_id.to_string(), SshHostToolConsent { hub, agent: hub && agent });
        write_ssh_hosts(&self.base_dir, &self.ssh_store).map_err(|e| e.to_string())
    }

    /// Validates whether a peer Mac may rename a stopped Android AVD to a newly booted emulator serial.
    pub fn validate_peer_avd_rename(
        &self,
        host_id: &str,
        requested_id: &str,
        returned: &DeviceSummary,
    ) -> Result<(), String> {
        if returned.id == requested_id {
            return Ok(());
        }
        let existing = self.devices.iter().find(|d| d.host_id == host_id && d.id == requested_id);
        let was_stopped_avd = existing.is_some_and(|d| d.platform == DevicePlatform::Android && !d.booted);
        let serial_taken = self.devices.iter().any(|d| d.host_id == host_id && d.id == returned.id);
        if was_stopped_avd
            && returned.platform == DevicePlatform::Android
            && is_emulator_serial(&returned.id)
            && !serial_taken
        {
            Ok(())
        } else {
            Err("Peer returned an unexpected device id.".to_string())
        }
    }

    pub fn can_share_with_peers(&self) -> bool {
        self.consent.streaming && self.consent.peer_sharing
    }

    pub fn can_share_with_mobile(&self) -> bool {
        self.consent.streaming && self.consent.mobile_sharing
    }

    pub fn on_reveal(&mut self, listener: impl FnMut(&str, Option<(&str, &str)>) + 'static) {
        self.reveal_listeners.push(Box::new(listener));
    }

    pub fn emit_reveal(&mut self, chat_id: &str, target: Option<(&str, &str)>) {
        for l in &mut self.reveal_listeners {
            l(chat_id, target);
        }
    }

    pub fn chat_screenshot_dir(&self, chat_id: &str) -> PathBuf {
        self.base_dir.join("screenshots").join(chat_id)
    }

    pub fn remove_chat_screenshots(&self, chat_id: &str) {
        drop(fs::remove_dir_all(self.chat_screenshot_dir(chat_id)));
    }
}
