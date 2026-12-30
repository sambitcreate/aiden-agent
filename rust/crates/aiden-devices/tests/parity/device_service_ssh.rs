//! port-of: main/services/devices/device-service-ssh.test.ts

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aiden_devices::device_actions::DeviceCommandResult;
use aiden_devices::device_runtime::{
    AgentDeviceReady, DeviceFetchPort, DeviceMaintenancePort, DeviceProxyFactory, DeviceProxyHandle, DeviceService,
    DeviceServicePorts, DeviceSshPort, FetchResponse, HostPortError, HostReady, LocalDeviceHostPort, SshHostPort,
};
use aiden_devices::device_tool_maintenance::{DeviceToolMaintenanceError, ToolMaintenancePolicy, ToolMaintenanceSpec};
use aiden_devices::shared::{
    DeviceConsent, DeviceConsentKind, DeviceHostCheck, DeviceHostPlatformCheck, DeviceHostStatus,
    DeviceStreamGrant as SharedGrant, DeviceToolId, SshDeviceHostConfig,
};
use aiden_devices::ssh_host_store::read_ssh_hosts;
use serde_json::Value;
use tempfile::tempdir;

const REMOTE_PHONE: &str = "AAAAAAAA-0000-4000-8000-000000000001";

fn mini() -> SshDeviceHostConfig {
    SshDeviceHostConfig {
        id: "ssh-mini01".to_string(),
        label: "Mac mini".to_string(),
        target: "me@mini.local".to_string(),
        identity_file: None,
        port: None,
    }
}
fn studio() -> SshDeviceHostConfig {
    SshDeviceHostConfig {
        id: "ssh-studio".to_string(),
        label: "Studio".to_string(),
        target: "studio".to_string(),
        identity_file: None,
        port: Some(2222),
    }
}
fn simctl() -> String {
    serde_json::json!({
        "devices": {
            "com.apple.CoreSimulator.SimRuntime.iOS-27-0": [
                { "udid": REMOTE_PHONE, "name": "iPhone 17 Pro", "state": "Shutdown", "isAvailable": true, "deviceTypeIdentifier": "iPhone-17-Pro" }
            ]
        }
    })
    .to_string()
}

#[derive(Clone, Default)]
struct SshOpts {
    missing: bool,
    fails: Option<String>,
    probe_fails: Option<String>,
    agent_missing: bool,
    port: u16,
}

#[derive(Default)]
struct SshLogs {
    /// Runs once while the next host connects.
    mid_connect: Option<Box<dyn FnOnce() + Send>>,
    logs: HashMap<String, Vec<String>>,
    created: Vec<String>,
    opts: HashMap<String, SshOpts>,
    local_targets: Vec<String>,
}

struct FakeSsh {
    state: Arc<Mutex<SshLogs>>,
}

struct FakeSshHost {
    config: SshDeviceHostConfig,
    state: Arc<Mutex<SshLogs>>,
    ready: Mutex<Option<HostReady>>,
    missing: Mutex<bool>,
}

impl DeviceSshPort for FakeSsh {
    fn create(&self, config: &SshDeviceHostConfig) -> Arc<dyn SshHostPort> {
        let opts = self.state.lock().unwrap().opts.get(&config.id).cloned().unwrap_or_default();
        self.state.lock().unwrap().created.push(format!("{}:{}", config.id, config.target));
        Arc::new(FakeSshHost {
            config: config.clone(),
            state: Arc::clone(&self.state),
            ready: Mutex::new(None),
            missing: Mutex::new(opts.missing),
        })
    }
    fn is_local_target(&self, config: &SshDeviceHostConfig) -> bool {
        self.state.lock().unwrap().local_targets.contains(&config.target)
    }
}

impl FakeSshHost {
    fn log(&self, line: impl Into<String>) {
        self.state.lock().unwrap().logs.entry(self.config.id.clone()).or_default().push(line.into());
    }
    fn opts(&self) -> SshOpts {
        self.state.lock().unwrap().opts.get(&self.config.id).cloned().unwrap_or_default()
    }
}

impl SshHostPort for FakeSshHost {
    fn ensure_ready(
        &self,
        allow_install: bool,
        on_phase: &mut dyn FnMut(DeviceHostStatus, Option<&str>),
    ) -> Result<HostReady, HostPortError> {
        self.log(format!("ensureReady:{allow_install}"));
        let landed = self.state.lock().unwrap().mid_connect.take();
        if let Some(landed) = landed {
            landed();
        }
        let opts = self.opts();
        if let Some(error) = &opts.fails {
            return Err(HostPortError::Failed(error.clone()));
        }
        if *self.missing.lock().unwrap() {
            if !allow_install {
                return Err(HostPortError::ToolsMissing("expo-device-hub".to_string()));
            }
            on_phase(DeviceHostStatus::Installing, Some("Updating device hub from 0.11.0 to 0.12.0…"));
            *self.missing.lock().unwrap() = false;
        }
        on_phase(DeviceHostStatus::Starting, None);
        let port = if opts.port == 0 { 41001 } else { opts.port };
        let ready = HostReady {
            node_path: "/opt/homebrew/bin/node".to_string(),
            hub_origin: format!("http://127.0.0.1:{port}"),
            helpers: aiden_devices::device_actions::DeviceHostHelpers::default(),
        };
        *self.ready.lock().unwrap() = Some(ready.clone());
        Ok(ready)
    }
    fn ensure_agent_ready(
        &self,
        allow_install: bool,
        _on_phase: &mut dyn FnMut(DeviceHostStatus, Option<&str>),
    ) -> Result<AgentDeviceReady, HostPortError> {
        self.log(format!("ensureAgentReady:{allow_install}"));
        if self.opts().agent_missing && !allow_install {
            return Err(HostPortError::ToolsMissing("agent-device".to_string()));
        }
        Ok(AgentDeviceReady {
            base_url: "http://127.0.0.1:41002".to_string(),
            token: "remote-token".to_string(),
            entry_path: "/remote/agent.mjs".to_string(),
        })
    }
    fn inspect(&self) -> Result<DeviceHostCheck, String> {
        self.log("inspect");
        if let Some(error) = self.opts().probe_fails {
            return Err(error);
        }
        Ok(DeviceHostCheck::Connected {
            node_version: "22.12.0".to_string(),
            platforms: vec![DeviceHostPlatformCheck { platform: "ios".to_string(), available: true, reason: None }],
            tools: None,
        })
    }
    fn current(&self) -> Option<HostReady> {
        self.ready.lock().unwrap().clone()
    }
    fn run(&self, command: &str, args: &[String], _timeout_ms: Option<u64>) -> Result<DeviceCommandResult, String> {
        let joined = std::iter::once(command.to_string()).chain(args.iter().cloned()).collect::<Vec<_>>().join(" ");
        self.log(format!("run:{joined}"));
        if command == "xcrun" && args.get(1).map(String::as_str) == Some("list") {
            return Ok(DeviceCommandResult { stdout: simctl(), stderr: String::new(), code: 0 });
        }
        Ok(DeviceCommandResult { stdout: String::new(), stderr: String::new(), code: 0 })
    }
    fn tools(&self) -> Option<aiden_devices::shared::DeviceToolVersions> {
        Some(aiden_devices::shared::DeviceToolVersions {
            hub: aiden_devices::shared::DeviceToolVersion {
                required_version: "0.12.0".to_string(),
                installed_versions: vec!["0.12.0".to_string()],
                running_version: None,
            },
            agent: aiden_devices::shared::DeviceToolVersion {
                required_version: "0.21.12".to_string(),
                installed_versions: vec!["0.21.12".to_string()],
                running_version: None,
            },
        })
    }
    fn stop_agent(&self) {
        self.log("stopAgent");
    }
    fn stop(&self) {
        self.log("stop");
        *self.ready.lock().unwrap() = None;
    }
}

struct LocalState {
    /// Runs once inside the next `install_tool`, like the gate in the TypeScript fake.
    mid_install: Option<Box<dyn FnOnce() + Send>>,
    calls: Vec<String>,
    current: Option<HostReady>,
    hub_installed: bool,
}

struct FakeLocal {
    state: Arc<Mutex<LocalState>>,
}

impl LocalDeviceHostPort for FakeLocal {
    fn platform_availability(
        &self,
        platform: aiden_devices::shared::DevicePlatform,
    ) -> aiden_devices::shared::DevicePlatformAvailability {
        aiden_devices::shared::DevicePlatformAvailability { platform, available: true, reason: None }
    }
    fn hub_installed(&self) -> bool {
        self.state.lock().unwrap().hub_installed
    }
    fn agent_installed(&self) -> bool {
        true
    }
    fn current(&self) -> Option<HostReady> {
        self.state.lock().unwrap().current.clone()
    }
    fn ensure_ready(
        &self,
        allow_install: bool,
        _on: &mut dyn FnMut(DeviceHostStatus, Option<&str>),
    ) -> Result<HostReady, HostPortError> {
        let mut state = self.state.lock().unwrap();
        state.calls.push(format!("ensureReady:{allow_install}"));
        let ready = HostReady {
            node_path: "/electron".to_string(),
            hub_origin: "http://127.0.0.1:52000".to_string(),
            helpers: aiden_devices::device_actions::DeviceHostHelpers::default(),
        };
        state.current = Some(ready.clone());
        Ok(ready)
    }
    fn install_tool(&self, tool: DeviceToolId) -> Option<Result<(), String>> {
        let mut state = self.state.lock().unwrap();
        state.calls.push(format!("installTool:{}", if tool == DeviceToolId::Hub { "hub" } else { "agent" }));
        if let Some(landed) = state.mid_install.take() {
            landed();
        }
        Some(Ok(()))
    }
    fn ensure_agent_ready(&self, allow_install: bool) -> Result<AgentDeviceReady, HostPortError> {
        self.state.lock().unwrap().calls.push(format!("ensureAgentReady:{allow_install}"));
        Err(HostPortError::Failed("not used".to_string()))
    }
    fn run(&self, command: &str, args: &[String], _timeout_ms: Option<u64>) -> Result<DeviceCommandResult, String> {
        let mut joined = vec![command.to_string()];
        joined.extend(args.iter().cloned());
        self.state.lock().unwrap().calls.push(format!("run:{}", joined.join(" ")));
        Ok(DeviceCommandResult { stdout: "{\"devices\":{}}".to_string(), stderr: String::new(), code: 0 })
    }
    fn stop_agent(&self) {
        self.state.lock().unwrap().calls.push("stopAgent".to_string());
    }
    fn stop(&self) {
        let mut state = self.state.lock().unwrap();
        state.calls.push("stop".to_string());
        state.current = None;
    }
}

struct HubState {
    calls: Vec<String>,
}
struct FakeHub {
    state: Arc<Mutex<HubState>>,
}
impl DeviceFetchPort for FakeHub {
    fn fetch(&self, _method: &str, url: &str, _body: Option<&[u8]>, _timeout: u64) -> Result<FetchResponse, String> {
        self.state.lock().unwrap().calls.push(url.to_string());
        Ok(FetchResponse {
            ok: true,
            status: 200,
            content_type: Some("application/json".to_string()),
            body: b"{\"ok\":true}".to_vec(),
        })
    }
}

#[derive(Default)]
struct ProxyState {
    legacy: usize,
    closed_hosts: Vec<String>,
}
struct FakeProxyFactory {
    state: Arc<Mutex<ProxyState>>,
}
impl DeviceProxyFactory for FakeProxyFactory {
    fn start(
        &self,
        _resolve: aiden_devices::device_runtime::HubResolver,
    ) -> Result<Box<dyn DeviceProxyHandle>, String> {
        self.state.lock().unwrap().legacy += 1;
        Ok(Box::new(FakeProxy { state: Arc::clone(&self.state) }))
    }
}
struct FakeProxy {
    state: Arc<Mutex<ProxyState>>,
}
impl DeviceProxyHandle for FakeProxy {
    fn mint_grant(&mut self, now_ms: i64) -> SharedGrant {
        SharedGrant { origin: "http://127.0.0.1:53000".to_string(), token: "T".repeat(43), expires_at: now_ms + 60_000 }
    }
    fn close_host(&mut self, host_id: &str) {
        self.state.lock().unwrap().closed_hosts.push(host_id.to_string());
    }
    fn close(&mut self) {}
}

struct FakeMaintenance {
    state: Arc<Mutex<Vec<(String, Vec<String>)>>>,
}
impl DeviceMaintenancePort for FakeMaintenance {
    fn run(
        &self,
        _node: &str,
        _root: &Path,
        specs: &[ToolMaintenanceSpec],
        policy: ToolMaintenancePolicy,
    ) -> Result<Vec<String>, DeviceToolMaintenanceError> {
        self.state.lock().unwrap().push((
            match policy {
                ToolMaintenancePolicy::Prune => "prune".to_string(),
                ToolMaintenancePolicy::Reclaim => "reclaim".to_string(),
            },
            specs.iter().map(|s| format!("{}@{}", s.name, s.version)).collect(),
        ));
        Ok(vec![])
    }
}

struct Env {
    _dir: tempfile::TempDir,
    base: PathBuf,
    service: DeviceService,
    ssh: Arc<Mutex<SshLogs>>,
    local: Arc<Mutex<LocalState>>,
    hub: Arc<Mutex<HubState>>,
    proxy: Arc<Mutex<ProxyState>>,
    maintenance: Arc<Mutex<Vec<(String, Vec<String>)>>>,
}

fn env_with(
    consent: DeviceConsent,
    hosts: Vec<SshDeviceHostConfig>,
    tool_consent: Value,
    setup: impl FnOnce(&Path, &mut SshLogs),
    run: impl FnOnce(&mut Env),
) {
    let dir = tempdir().unwrap();
    let base = dir.path().to_path_buf();
    if consent.streaming || consent.agent_access {
        aiden_devices::device_service::write_device_consent(&base, &consent).unwrap();
    }
    if !hosts.is_empty() {
        fs::create_dir_all(&base).unwrap();
        fs::write(
            base.join("ssh-hosts.json"),
            format!("{}\n", serde_json::json!({ "version": 1, "hosts": hosts, "toolConsent": tool_consent })),
        )
        .unwrap();
    }
    let mut logs = SshLogs::default();
    setup(&base, &mut logs);
    let ssh = Arc::new(Mutex::new(logs));
    let pinned_hub = base.join("tools/expo-device-hub/0.12.0/.install-complete").exists();
    let older_hub = base.join("tools/expo-device-hub/0.11.0/.install-complete").exists();
    let local_state = Arc::new(Mutex::new(LocalState {
        mid_install: None,
        calls: Vec::new(),
        current: None,
        hub_installed: pinned_hub || !older_hub,
    }));
    let hub_state = Arc::new(Mutex::new(HubState { calls: Vec::new() }));
    let proxy_state = Arc::new(Mutex::new(ProxyState::default()));
    let maintenance = Arc::new(Mutex::new(Vec::new()));
    let ports = DeviceServicePorts {
        host: Arc::new(FakeLocal { state: Arc::clone(&local_state) }),
        fetch: Arc::new(FakeHub { state: Arc::clone(&hub_state) }),
        peers: None,
        ssh: Some(Arc::new(FakeSsh { state: Arc::clone(&ssh) })),
        start_proxy: Arc::new(FakeProxyFactory { state: Arc::clone(&proxy_state) }),
        input: None,
        run_maintenance: Some(Arc::new(FakeMaintenance { state: Arc::clone(&maintenance) })),
        now_ms: Arc::new(|| 1_000),
    };
    let service = DeviceService::new(base.clone(), true, ports);
    let mut env =
        Env { _dir: dir, base, service, ssh, local: local_state, hub: hub_state, proxy: proxy_state, maintenance };
    run(&mut env);
    env.service.stop();
}

const STREAMING: DeviceConsent =
    DeviceConsent { streaming: true, agent_access: false, peer_sharing: false, mobile_sharing: false };
const AGENT: DeviceConsent =
    DeviceConsent { streaming: true, agent_access: true, peer_sharing: false, mobile_sharing: false };

/// The user turns `kind` off while a job runs; the service applies it after the job.
fn revoke(env: &Env, kind: DeviceConsentKind) -> Box<dyn FnOnce() + Send> {
    let view = env.service.view();
    Box::new(move || view.begin_revoke(kind))
}

fn local_installs(env: &Env) -> Vec<String> {
    env.local.lock().unwrap().calls.iter().filter(|call| call.starts_with("installTool:")).cloned().collect()
}

fn ssh_logs(env: &Env, id: &str) -> Vec<String> {
    env.ssh.lock().unwrap().logs.get(id).cloned().unwrap_or_default()
}

/// ts: saved SSH hosts load after This Mac without contacting them
#[test]
fn saved_ssh_hosts_load_after_local() {
    env_with(
        DeviceConsent::default(),
        vec![mini()],
        serde_json::json!({}),
        |_, _| {},
        |env| {
            let state = env.service.load().clone();
            assert_eq!(state.hosts[0].id, "local");
            assert_eq!(state.hosts[1].id, "ssh-mini01");
            assert_eq!(state.hosts[1].kind, aiden_devices::shared::DeviceHostKind::Ssh);
            assert_eq!(state.hosts[1].status, DeviceHostStatus::Stopped);
            assert_eq!(state.hosts[1].detail.as_deref(), Some("Not connected. Aiden connects only when you ask."));
            assert_eq!(env.ssh.lock().unwrap().created, vec!["ssh-mini01:me@mini.local"]);
            assert!(env.ssh.lock().unwrap().logs.values().all(Vec::is_empty), "loading never contacts a host");
        },
    );
}

/// ts: a full refresh connects SSH hosts and lists their simulators; this-Mac targets are skipped
#[test]
fn full_refresh_lists_ssh_and_skips_local_targets() {
    env_with(
        STREAMING,
        vec![mini(), studio()],
        serde_json::json!({}),
        |_, logs| {
            logs.local_targets.push("studio".to_string());
            logs.opts.insert("ssh-studio".to_string(), SshOpts { port: 41002, ..Default::default() });
        },
        |env| {
            let state = env.service.refresh();
            let mini_host = state.hosts.iter().find(|h| h.id == "ssh-mini01").unwrap();
            assert_eq!(mini_host.status, DeviceHostStatus::Ready);
            assert!(state.devices.iter().any(|d| d.host_id == "ssh-mini01" && d.id == REMOTE_PHONE));
            let studio_host = state.hosts.iter().find(|h| h.id == "ssh-studio").unwrap();
            assert_eq!(studio_host.status, DeviceHostStatus::Unavailable);
            assert!(studio_host.detail.as_deref().unwrap_or_default().contains("This Mac"));
            assert_eq!(ssh_logs(env, "ssh-mini01")[0], "ensureReady:false");
            assert!(ssh_logs(env, "ssh-studio").is_empty());
        },
    );
}

/// ts: a host the user never approved asks for Install, and an approved host updates on the next connect
#[test]
fn unapproved_host_asks_for_install_approved_updates() {
    env_with(
        STREAMING,
        vec![mini(), studio()],
        serde_json::json!({ "ssh-studio": { "hub": true, "agent": false } }),
        |_, logs| {
            logs.opts.insert("ssh-mini01".to_string(), SshOpts { missing: true, ..Default::default() });
            logs.opts.insert("ssh-studio".to_string(), SshOpts { missing: true, ..Default::default() });
        },
        |env| {
            let state = env.service.refresh();
            let mini_host = state.hosts.iter().find(|h| h.id == "ssh-mini01").unwrap();
            assert_eq!(mini_host.status, DeviceHostStatus::NeedsConsent);
            assert!(
                mini_host.detail.as_deref().unwrap_or_default().contains("Install the simulator helpers on Mac mini")
            );
            let studio_host = state.hosts.iter().find(|h| h.id == "ssh-studio").unwrap();
            assert_eq!(studio_host.status, DeviceHostStatus::Ready);
            assert_eq!(ssh_logs(env, "ssh-studio")[0], "ensureReady:true");
            assert!(read_ssh_hosts(&env.base).tool_consent["ssh-studio"].hub);
            assert!(!read_ssh_hosts(&env.base).tool_consent["ssh-studio"].agent);
        },
    );
}

/// ts: SSH simulators open through the forwarded hub, and the proxy forgets a host that drops
#[test]
fn ssh_simulators_open_and_proxy_forgets_dropped_host() {
    env_with(
        STREAMING,
        vec![mini()],
        serde_json::json!({}),
        |_, logs| {
            logs.opts.insert("ssh-mini01".to_string(), SshOpts { port: 41001, ..Default::default() });
        },
        |env| {
            env.service.refresh();
            let session = env
                .service
                .open("chat-1", "ssh-mini01", REMOTE_PHONE, aiden_devices::shared::DeviceSessionOpenedBy::User)
                .unwrap();
            assert_eq!(session.host_id, "ssh-mini01");
            assert_eq!(session.device_id, REMOTE_PHONE);
            assert!(ssh_logs(env, "ssh-mini01").iter().any(|l| l.starts_with("run:xcrun simctl list")));
            assert!(env.hub.lock().unwrap().calls.iter().any(|url| url.ends_with("/vendor/serve-sim/grid/api/start")));
            env.service.stream_grant().unwrap();
            assert_eq!(env.proxy.lock().unwrap().legacy, 1);
            env.service.remove_ssh_host("ssh-mini01").unwrap();
            assert!(ssh_logs(env, "ssh-mini01").contains(&"stop".to_string()));
            assert!(env.proxy.lock().unwrap().closed_hosts.contains(&"ssh-mini01".to_string()));
            assert!(env.service.sessions_for_chat("chat-1").is_empty());
        },
    );
}

/// ts: turning streaming off disconnects SSH hosts and forgets their install approval
#[test]
fn streaming_off_disconnects_ssh_and_forgets_approval() {
    env_with(
        STREAMING,
        vec![mini()],
        serde_json::json!({ "ssh-mini01": { "hub": true, "agent": true } }),
        |_, logs| {
            logs.opts.insert("ssh-mini01".to_string(), SshOpts { port: 41001, ..Default::default() });
        },
        |env| {
            env.service.refresh();
            assert_eq!(
                env.service.state().hosts.iter().find(|h| h.id == "ssh-mini01").unwrap().status,
                DeviceHostStatus::Ready
            );
            let state = env.service.revoke_consent(DeviceConsentKind::Streaming).unwrap();
            let ssh = state.hosts.iter().find(|h| h.id == "ssh-mini01").unwrap();
            assert_eq!(ssh.status, DeviceHostStatus::Stopped);
            assert_eq!(ssh.detail.as_deref(), Some("Not connected. Aiden connects only when you ask."));
            assert!(ssh_logs(env, "ssh-mini01").contains(&"stop".to_string()));
            assert!(state.devices.iter().all(|d| d.host_id == "local"));
            assert!(env.service.sessions_for_chat("c").is_empty());
            assert!(read_ssh_hosts(&env.base).tool_consent.is_empty());
        },
    );
}

/// ts: removing a host stops its helpers there; editing its destination replaces the connection
#[test]
fn removing_and_editing_ssh_host() {
    env_with(
        STREAMING,
        vec![mini()],
        serde_json::json!({ "ssh-mini01": { "hub": true, "agent": false } }),
        |_, logs| {
            logs.opts.insert("ssh-mini01".to_string(), SshOpts { port: 41001, ..Default::default() });
        },
        |env| {
            env.service.refresh();
            let mut edited = mini();
            edited.target = "me@mini2.local".to_string();
            env.service.save_ssh_host(edited).unwrap();
            let created = env.ssh.lock().unwrap().created.clone();
            assert_eq!(created, vec!["ssh-mini01:me@mini.local".to_string(), "ssh-mini01:me@mini2.local".to_string()]);
            assert!(ssh_logs(env, "ssh-mini01").contains(&"stop".to_string()));
            assert_eq!(read_ssh_hosts(&env.base).hosts[0].target, "me@mini2.local");
            // Reloaded entry is stopped until explicitly connected again.
            let ssh = env.service.state().hosts.iter().find(|h| h.id == "ssh-mini01").unwrap();
            assert_eq!(ssh.status, DeviceHostStatus::Stopped);
            assert!(read_ssh_hosts(&env.base).tool_consent.is_empty(), "a new destination needs its own approval");

            let added = env.service.save_ssh_host(studio()).unwrap();
            assert_eq!(
                added.hosts.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
                ["local", "ssh-mini01", "ssh-studio"]
            );
            let twin = SshDeviceHostConfig { id: "ssh-studi2".to_string(), ..studio() };
            let refused = env.service.save_ssh_host(twin).unwrap_err();
            assert!(refused.contains("already uses this destination"), "{refused}");
            env.service.remove_ssh_host("ssh-studio").unwrap();
            assert!(ssh_logs(env, "ssh-studio").contains(&"stop".to_string()));
            assert_eq!(read_ssh_hosts(&env.base).hosts.len(), 1);
            env.service.remove_ssh_host("ssh-mini01").unwrap();
            assert!(read_ssh_hosts(&env.base).hosts.is_empty());
            assert!(env.service.state().hosts.iter().all(|h| h.id == "local"));
        },
    );
}

/// ts: agents drive a connected SSH host through that host's own agent-device config
#[test]
fn agents_drive_connected_ssh_host() {
    env_with(
        AGENT,
        vec![mini()],
        serde_json::json!({}),
        |base, logs| {
            // Seed the pinned local agent-device tool.
            let entry = base.join("tools/agent-device/0.21.12/node_modules/agent-device/bin/agent-device.mjs");
            fs::create_dir_all(entry.parent().unwrap()).unwrap();
            fs::write(entry, "").unwrap();
            fs::write(base.join("tools/agent-device/0.21.12/.install-complete"), "0.21.12\n").unwrap();
            logs.opts.insert("ssh-mini01".to_string(), SshOpts { port: 41001, ..Default::default() });
        },
        |env| {
            env.service.refresh();
            let (command, args) = env.service.agent_target("chat-1", "ssh-mini01", REMOTE_PHONE).unwrap();
            assert!(command.ends_with("bin/agent-device"), "{command}");
            assert_eq!(args[0], "--config");
            assert_eq!(args[2], "--session");
            assert!(args[3].starts_with("aiden-"));
            assert_eq!(args[3].len(), "aiden-".len() + 24);
            assert!(args[3][6..].bytes().all(|b| b.is_ascii_hexdigit()));
            let config: Value = serde_json::from_str(&fs::read_to_string(&args[1]).unwrap()).unwrap();
            assert_eq!(config["daemonBaseUrl"], "http://127.0.0.1:41002");
            assert_eq!(config["daemonAuthToken"], "remote-token");
            assert!(ssh_logs(env, "ssh-mini01").iter().any(|l| l == "ensureAgentReady:false"));
            let (_, other_args) = env.service.agent_target("chat-2", "ssh-mini01", REMOTE_PHONE).unwrap();
            assert_ne!(other_args[3], args[3]);
            assert_eq!(other_args[1], args[1]);
            assert!(env.service.agent_shim_dir().is_some());
        },
    );
}

/// ts: a host without agent tools sends the agent to the user instead of installing
#[test]
fn host_without_agent_tools_does_not_install() {
    env_with(
        AGENT,
        vec![mini()],
        serde_json::json!({}),
        |base, logs| {
            let entry = base.join("tools/agent-device/0.21.12/node_modules/agent-device/bin/agent-device.mjs");
            fs::create_dir_all(entry.parent().unwrap()).unwrap();
            fs::write(entry, "").unwrap();
            fs::write(base.join("tools/agent-device/0.21.12/.install-complete"), "0.21.12\n").unwrap();
            logs.opts
                .insert("ssh-mini01".to_string(), SshOpts { agent_missing: true, port: 41001, ..Default::default() });
        },
        |env| {
            env.service.refresh();
            let err = env.service.agent_target("chat-1", "ssh-mini01", REMOTE_PHONE).unwrap_err();
            assert_eq!(
                err,
                "Agent tools are not installed on Mac mini. Ask the user to install them in Settings → Devices & Bots → Simulator."
            );
            assert!(ssh_logs(env, "ssh-mini01").contains(&"ensureAgentReady:false".to_string()));
            assert!(!ssh_logs(env, "ssh-mini01").iter().any(|l| l == "ensureAgentReady:true"));
        },
    );
}

/// ts: Test connection checks a host without starting anything, and reports this Mac or the failure
#[test]
fn test_connection_checks_without_starting() {
    env_with(
        DeviceConsent::default(),
        vec![],
        serde_json::json!({}),
        |_, logs| {
            logs.local_targets.push("localhost".to_string());
            logs.opts.insert(
                "ssh-studio".to_string(),
                SshOpts { probe_fails: Some("ssh: connect refused".to_string()), ..Default::default() },
            );
        },
        |env| {
            let mut local = mini();
            local.target = "localhost".to_string();
            assert_eq!(env.service.test_ssh_host(&local), DeviceHostCheck::Local);
            let connected = env.service.test_ssh_host(&mini());
            match connected {
                DeviceHostCheck::Connected { node_version, platforms, .. } => {
                    assert_eq!(node_version, "22.12.0");
                    assert!(platforms[0].available);
                }
                other => panic!("unexpected {other:?}"),
            }
            let failed = env.service.test_ssh_host(&studio());
            assert!(matches!(failed, DeviceHostCheck::Failed { .. }));
            if let DeviceHostCheck::Failed { error } = failed {
                assert_eq!(error, "ssh: connect refused");
            }
            assert!(!ssh_logs(env, "ssh-mini01").iter().any(|l| l.starts_with("ensureReady")));
            assert!(ssh_logs(env, "ssh-mini01").contains(&"inspect".to_string()));
        },
    );
}

/// ts: checking versions is read-only and one host's failure never hides another's
#[test]
fn checking_versions_is_read_only() {
    env_with(
        DeviceConsent::default(),
        vec![mini(), studio()],
        serde_json::json!({}),
        |_, logs| {
            logs.opts.insert(
                "ssh-studio".to_string(),
                SshOpts { probe_fails: Some("timeout".to_string()), ..Default::default() },
            );
        },
        |env| {
            let state = env.service.inspect_tools();
            let mini_host = state.hosts.iter().find(|h| h.id == "ssh-mini01").unwrap();
            assert!(mini_host.tool_inspection_error.is_none());
            assert!(mini_host.tools.is_some());
            let studio_host = state.hosts.iter().find(|h| h.id == "ssh-studio").unwrap();
            assert_eq!(
                studio_host.tool_inspection_error.as_deref(),
                Some("Could not check versions: timeout Installed tools were not changed.")
            );
            assert!(ssh_logs(env, "ssh-mini01").iter().all(|l| l == "inspect"));
            assert!(ssh_logs(env, "ssh-studio").iter().all(|l| l == "inspect"));
        },
    );
}

/// ts: an outdated local hub updates only on an explicit Start, with progress, then reclaims old versions
#[test]
fn outdated_local_hub_updates_on_explicit_start() {
    env_with(
        STREAMING,
        vec![],
        serde_json::json!({}),
        |base, _| {
            // Older hub install on disk with no current host -> idle status suggests an update.
            let dir = base.join("tools/expo-device-hub/0.11.0");
            fs::create_dir_all(dir.join("node_modules/expo-device-hub/dist/server")).unwrap();
            fs::write(dir.join("node_modules/expo-device-hub/dist/server/cli.mjs"), "").unwrap();
            fs::write(dir.join(".install-complete"), "0.11.0\n").unwrap();
        },
        |env| {
            let state = env.service.load().clone();
            assert_eq!(state.host_status, DeviceHostStatus::Stopped);
            assert!(
                state
                    .host_statuses
                    .get("local")
                    .unwrap()
                    .detail
                    .as_deref()
                    .unwrap_or_default()
                    .contains("0.12.0 replaces 0.11.0")
            );
            env.service.refresh_local();
            assert!(env.local.lock().unwrap().calls.is_empty(), "loading and refreshing never install");
            let details = Arc::new(Mutex::new(Vec::new()));
            let seen = Arc::clone(&details);
            env.service.on_state(move |state| {
                seen.lock().unwrap().push(state.host_statuses.get("local").and_then(|host| host.detail.clone()));
            });
            let started = env.service.start_host("local").unwrap();
            assert_eq!(started.host_status, DeviceHostStatus::Ready);
            assert_eq!(env.local.lock().unwrap().calls[0], "ensureReady:true");
            let updating = "Updating the device hub from 0.11.0 to 0.12.0…";
            assert!(details.lock().unwrap().iter().flatten().any(|detail| detail == updating), "{details:?}");
            let reclaimed = env.maintenance.lock().unwrap().clone();
            assert_eq!(reclaimed, [("reclaim".to_string(), vec!["expo-device-hub@0.12.0".to_string()])]);
        },
    );
}

/// ts: manual updates need the matching permission, and Prune uses the locked maintenance pass
#[test]
fn manual_updates_need_matching_permission() {
    env_with(
        STREAMING,
        vec![],
        serde_json::json!({}),
        |_, _| {},
        |env| {
            let err = env.service.update_tool("local", DeviceToolId::Agent).unwrap_err();
            assert_eq!(err, "Turn on agent access before installing agent tools.");
            env.service.update_tool("local", DeviceToolId::Hub).unwrap();
            assert_eq!(local_installs(env), ["installTool:hub"]);
            // Pruning runs through the hub's Node.
            env.service.start_host("local").unwrap();
            env.service.prune_tools().unwrap();
            let calls = env.maintenance.lock().unwrap().clone();
            let last = calls.last().unwrap();
            assert_eq!(last.0, "prune");
            assert_eq!(last.1, vec!["expo-device-hub@0.12.0", "agent-device@0.21.12"]);
        },
    );
}

/// ts: quitting stops every SSH host
#[test]
fn quitting_stops_every_ssh_host() {
    env_with(
        STREAMING,
        vec![mini(), studio()],
        serde_json::json!({}),
        |_, logs| {
            logs.opts.insert("ssh-studio".to_string(), SshOpts { port: 41002, ..Default::default() });
        },
        |env| {
            env.service.refresh();
            assert_eq!(
                env.service
                    .state()
                    .hosts
                    .iter()
                    .filter(
                        |h| h.kind == aiden_devices::shared::DeviceHostKind::Ssh && h.status == DeviceHostStatus::Ready
                    )
                    .count(),
                2
            );
            // Harness calls stop() after the closure; trigger teardown assertions via explicit stop now.
            env.service.stop();
            assert!(ssh_logs(env, "ssh-mini01").contains(&"stop".to_string()));
            assert!(ssh_logs(env, "ssh-studio").contains(&"stop".to_string()));
            assert!(
                env.service
                    .state()
                    .hosts
                    .iter()
                    .all(|h| h.id == "local" || h.id == "ssh-mini01" || h.id == "ssh-studio")
            );
            env.service.stop();
        },
    );
}

/// ts: a queued local agent-tool update never installs after agent access is revoked
#[test]
fn queued_local_agent_update_fenced_by_revoke() {
    env_with(
        AGENT,
        vec![],
        serde_json::json!({}),
        |_, _| {},
        |env| {
            let off = revoke(env, DeviceConsentKind::AgentAccess);
            env.local.lock().unwrap().mid_install = Some(off);
            env.service.update_tool("local", DeviceToolId::Agent).unwrap();
            // Queued before the revoke, so it runs before the service applies it.
            let refused = env.service.update_tool("local", DeviceToolId::Agent).unwrap_err();
            assert!(refused.contains("Agent access was turned off"), "{refused}");
            assert_eq!(local_installs(env), ["installTool:agent"], "only the install already under way ran");
        },
    );
}

/// ts: a queued local hub update never installs after streaming is turned off
#[test]
fn queued_local_hub_update_fenced_by_streaming_off() {
    env_with(
        STREAMING,
        vec![],
        serde_json::json!({}),
        |_, _| {},
        |env| {
            let off = revoke(env, DeviceConsentKind::Streaming);
            env.local.lock().unwrap().mid_install = Some(off);
            env.service.update_tool("local", DeviceToolId::Hub).unwrap();
            let refused = env.service.update_tool("local", DeviceToolId::Hub).unwrap_err();
            assert!(refused.contains("streaming was turned off"), "{refused}");
            assert_eq!(local_installs(env), ["installTool:hub"]);
        },
    );
}

/// ts: an SSH agent-tool update that loses an agent-access revoke while connecting installs nothing
#[test]
fn ssh_agent_update_fenced_by_revoke() {
    env_with(
        AGENT,
        vec![mini()],
        serde_json::json!({}),
        |_, logs| {
            logs.opts.insert("ssh-mini01".to_string(), SshOpts { agent_missing: true, ..Default::default() });
        },
        |env| {
            let off = revoke(env, DeviceConsentKind::AgentAccess);
            env.ssh.lock().unwrap().mid_connect = Some(off);
            let refused = env.service.update_tool("ssh-mini01", DeviceToolId::Agent).unwrap_err();
            assert!(refused.contains("Agent access was turned off"), "{refused}");
            let log = ssh_logs(env, "ssh-mini01");
            assert!(log.iter().any(|line| line == "ensureReady:true"), "{log:?}");
            assert!(!log.iter().any(|line| line == "ensureAgentReady:true"), "{log:?}");
        },
    );
}
