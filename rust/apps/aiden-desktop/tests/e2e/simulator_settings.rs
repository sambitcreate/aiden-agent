//! port-of: renderer/components/settings/simulator-settings.test.tsx
//!
//! Desktop e2e ports of the two joined Settings → Simulator cases: destination visibility
//! without the devices capability, and the real `DeviceService` + `LocalDeviceHost`
//! missing-Node setup error with Retry recovery and consent retention.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use aiden_devices::device_actions::{DeviceCommandOptions, DeviceCommandResult};
use aiden_devices::device_runtime::HostPortError;
use aiden_devices::device_toolchain::{DEVICE_HUB, NODE_REQUIRED_REASON, NpmRunner, device_tool_paths};
use aiden_devices::local_device_host::{AbortSignal, HostChild, LocalDeviceHost, LocalDeviceHostDeps};
use aiden_devices::shared::devices::DeviceHostStatus;
use aiden_e2e::{AppHarness, Options};
use aiden_settings_core::section::{assistant_settings_pages, available_settings_destinations};
use aiden_settings_core::{SETTINGS_DESTINATIONS, SETTINGS_SECTIONS, SettingsCapabilities, SettingsSection};

use crate::environment_devices_support::FakeDeviceBackend;

struct CustomPortsGuard;
impl Drop for CustomPortsGuard {
    fn drop(&mut self) {
        aiden_desktop::devices::clear_test_ports_factory();
    }
}

struct FakeRunningChild {
    killed: AtomicBool,
}

impl HostChild for FakeRunningChild {
    fn pid(&self) -> Option<u32> {
        Some(42_420)
    }
    fn startup_error(&self) -> Option<String> {
        None
    }
    fn exit_code(&self) -> Option<i32> {
        self.killed.load(Ordering::SeqCst).then_some(0)
    }
    fn signal_code(&self) -> Option<String> {
        None
    }
    fn kill(&self, _signal: &str) -> bool {
        self.killed.store(true, Ordering::SeqCst);
        true
    }
    fn wait_exit(&self) -> (Option<i32>, Option<String>) {
        (Some(0), None)
    }
}

struct MissingNodeHostDeps {
    base_dir: PathBuf,
    env: HashMap<String, String>,
    has_node: Arc<AtomicBool>,
}

impl LocalDeviceHostDeps for MissingNodeHostDeps {
    fn base_dir(&self) -> &Path {
        &self.base_dir
    }
    fn platform(&self) -> &str {
        "darwin"
    }
    fn env(&self) -> &HashMap<String, String> {
        &self.env
    }
    fn path_exists(&self, file: &Path) -> bool {
        file.exists()
    }
    fn real_path(&self, file: &Path) -> Option<PathBuf> {
        std::fs::canonicalize(file).ok()
    }
    fn resolve_node_path(&self) -> Result<String, HostPortError> {
        if !self.has_node.load(Ordering::SeqCst) {
            return Err(HostPortError::Failed(NODE_REQUIRED_REASON.to_owned()));
        }
        Ok("/opt/node/bin/node".to_owned())
    }
    fn resolve_npm_runner(&self) -> Option<Arc<dyn NpmRunner>> {
        None
    }
    fn spawn(
        &self,
        _command: &str,
        _args: &[String],
        _env: &HashMap<String, String>,
    ) -> Result<Arc<dyn HostChild>, HostPortError> {
        Ok(Arc::new(FakeRunningChild { killed: AtomicBool::new(false) }))
    }
    fn run_command(
        &self,
        _command: &str,
        args: &[String],
        _options: &DeviceCommandOptions,
    ) -> Result<DeviceCommandResult, String> {
        let stdout = if args.iter().any(|arg| arg == "list") {
            r#"{"devices":{}}"#.to_owned()
        } else {
            "usage: simctl".to_owned()
        };
        Ok(DeviceCommandResult { code: 0, stderr: String::new(), stdout })
    }
    fn reserve_port(&self) -> Result<u16, HostPortError> {
        Ok(47_123)
    }
    fn fetch(&self, _url: &str, _timeout_ms: u64, _signal: &AbortSignal) -> Result<u16, String> {
        Ok(200)
    }
    fn sleep(&self, _ms: u64) {}
    fn now_ms(&self) -> i64 {
        1_700_000_000_000
    }
    fn is_process_alive(&self, _pid: u32) -> bool {
        true
    }
    fn kill(&self, _pid: u32, _signal: &str) {}
    fn read_process_field(&self, _pid: u32, _field: &str) -> Option<String> {
        None
    }
}

/// ts: Simulator is a settings destination hidden without the devices capability
#[test]
fn simulator_is_a_settings_destination_hidden_without_the_devices_capability() {
    assert!(SETTINGS_SECTIONS.contains(&SettingsSection::Simulator));
    let destination = SETTINGS_DESTINATIONS
        .iter()
        .find(|entry| entry.id == SettingsSection::Simulator)
        .expect("Simulator destination");
    assert!(destination.keywords.contains(&"ios"));

    let caps_for = |devices: bool| SettingsCapabilities::electron(true, devices, true, true, true);
    let has_simulator = |devices: bool| {
        available_settings_destinations(&caps_for(devices)).iter().any(|e| e.id == SettingsSection::Simulator)
    };
    assert!(!has_simulator(false));
    assert!(has_simulator(true));

    assert!(!assistant_settings_pages(&caps_for(false)).iter().any(|p| p == "Simulator"));
    assert!(assistant_settings_pages(&caps_for(true)).iter().any(|p| p == "Simulator"));

    // Verify in the real desktop Settings shell: Simulator hides when devices is disabled and mounts when enabled.
    let mut app = AppHarness::launch(Options::default().with_platform(aiden_core::Platform::MacOs));
    app.finish_lm_studio_onboarding();
    app.h.update(|s, _| s.devices.enabled_by_flag = false);
    app.click_button("Settings");
    app.wait_until("Settings navigation", |a| a.role("navigation", "Settings").is_some());
    assert!(app.button("Simulator").is_none(), "Simulator nav hidden when devices disabled");

    app.h.update(|s, _| s.devices.enabled_by_flag = true);
    app.wait_until("Simulator nav visible", |a| a.button("Simulator").is_some());
    app.click_button("Simulator");
    app.wait_until("Simulator heading", |a| a.role("heading", "Simulator").is_some());
}

/// ts: Settings offers Retry for the real service's missing-Node setup error and keeps consent
#[test]
fn settings_offers_retry_for_the_real_services_missing_node_setup_error_and_keeps_consent() {
    let has_node = Arc::new(AtomicBool::new(false));
    let backend = Arc::new(FakeDeviceBackend::new());
    let flag = Arc::clone(&has_node);
    let backend_for_factory = Arc::clone(&backend);
    aiden_desktop::devices::set_test_ports_factory(move |base_dir, _| {
        // Pre-install the hub fixture sentinel and entry so LocalDeviceHost resolves Node without npm.
        let tool = device_tool_paths(base_dir, DEVICE_HUB);
        std::fs::create_dir_all(tool.entry_path.parent().expect("entry parent")).unwrap();
        std::fs::write(&tool.sentinel, format!("{}\n", DEVICE_HUB.version)).unwrap();
        std::fs::write(&tool.entry_path, "// fake hub entry\n").unwrap();

        let mut env = HashMap::new();
        env.insert("HOME".to_owned(), base_dir.to_string_lossy().into_owned());
        let deps = Arc::new(MissingNodeHostDeps { base_dir: base_dir.to_path_buf(), env, has_node: Arc::clone(&flag) });
        let mut ports = backend_for_factory.ports(base_dir);
        ports.host = Arc::new(LocalDeviceHost::new(deps));
        ports
    });
    let _guard = CustomPortsGuard;

    let mut app = AppHarness::launch(Options::default().with_platform(aiden_core::Platform::MacOs));
    app.finish_lm_studio_onboarding();
    app.click_button("Settings");
    app.wait_until("Settings navigation", |a| a.role("navigation", "Settings").is_some());
    app.click_button("Simulator");
    app.wait_until("Simulator streaming switch", |a| a.role("switch", "Simulator streaming").is_some());

    // Turning on Simulator streaming grants consent, runs the real LocalDeviceHost, and hits missing Node.
    // It asks before anything is downloaded.
    app.click_role("switch", "Simulator streaming");
    app.wait_until("the setup confirmation", |a| a.role("alertdialog", "Set up simulator streaming?").is_some());
    assert!(!app.state().devices.service.lock().unwrap().state().consent.streaming);
    app.click_button("Download and set up");
    app.wait_until("missing-Node error shown", |a| {
        a.has_text_containing("Simulator helpers require Node.js 22 or newer")
    });
    assert!(app.has_state("switch", "Simulator streaming", "checked"), "consent stays granted after failure");
    // The button waits for the failed setup to settle before it can start another.
    app.wait_until("an enabled Retry This Mac control", |a| {
        a.button("Retry This Mac").is_some() && !a.is_disabled("button", "Retry This Mac")
    });
    let failed_state = app.state().devices.service.lock().unwrap().state().clone();
    assert!(failed_state.consent.streaming);
    assert_eq!(failed_state.host_status, DeviceHostStatus::Error);

    // Once Node is available, clicking Retry This Mac recovers the host to Ready and keeps consent.
    has_node.store(true, Ordering::SeqCst);
    app.click_button("Retry This Mac");
    app.wait_until("host recovered to Ready", |a| {
        a.state().devices.service.lock().unwrap().state().host_status == DeviceHostStatus::Ready
    });
    let recovered = app.state().devices.service.lock().unwrap().state().clone();
    assert_eq!(recovered.host_status, DeviceHostStatus::Ready);
    assert!(recovered.consent.streaming);
}
