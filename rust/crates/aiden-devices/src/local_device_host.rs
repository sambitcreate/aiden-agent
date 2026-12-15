//! Local device host lifecycle: Xcode/Android SDK checks, hub backoff, stale hub reaping, agent-device shim.
//! Port of `main/services/devices/local-device-host.ts`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::device_actions::DeviceCommandResult;
use crate::device_toolchain::prepend_path_entries;
use crate::shared::{DeviceHostStatus, DevicePlatform, DevicePlatformAvailability};

pub const INITIAL_BACKOFF_MS: u64 = 1_000;
pub const MAX_BACKOFF_MS: u64 = 30_000;
pub const STABLE_UPTIME_MS: u64 = 60_000;

/// Maps `xcrun simctl help` output to a setup step the user can take (`xcodeUnavailableReason`).
pub fn xcode_unavailable_reason(result: &DeviceCommandResult) -> Option<String> {
    if result.code == 0 {
        return None;
    }
    let output = format!("{}\n{}", result.stderr, result.stdout).to_ascii_lowercase();
    let missing = result.code == 127
        || ["xcode-select: error", "unable to find utility", "invalid active developer path"]
            .iter()
            .any(|needle| output.contains(needle));
    Some(
        if missing {
            "Xcode was not found. Install Xcode from the App Store, open it once, then try again."
        } else if output.contains("license") {
            "Open Xcode once and accept its license, then try again."
        } else {
            "Xcode's simulator tools did not respond. Open Xcode once to finish its setup, then try again."
        }
        .to_string(),
    )
}

/// [`xcode_unavailable_reason`] for output whose exit code is only known to be a failure.
pub fn classify_xcode_failure(stderr: &str) -> String {
    let result = DeviceCommandResult { stdout: String::new(), stderr: stderr.to_string(), code: 1 };
    xcode_unavailable_reason(&result).unwrap_or_default()
}

/// Computes the next restart backoff delay (1s -> 2s -> 4s ... capped at 30s), resetting after stable uptime.
pub fn next_restart_backoff_ms(current_ms: u64, uptime_ms: u64) -> u64 {
    if uptime_ms >= STABLE_UPTIME_MS || current_ms == 0 {
        INITIAL_BACKOFF_MS
    } else {
        (current_ms.saturating_mul(2)).min(MAX_BACKOFF_MS)
    }
}

/// Android SDK detection from `ANDROID_HOME` / `ANDROID_SDK_ROOT` / `~/Library/Android/sdk`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AndroidSdkPaths {
    pub sdk_root: PathBuf,
    pub adb: PathBuf,
    pub emulator: PathBuf,
}

pub fn resolve_android_sdk(
    env: &HashMap<String, String>,
    home_dir: Option<&Path>,
    exists: impl Fn(&Path) -> bool,
) -> Result<AndroidSdkPaths, String> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(h) = env.get("ANDROID_HOME").filter(|s| !s.is_empty()) {
        candidates.push(PathBuf::from(h));
    }
    if let Some(r) = env.get("ANDROID_SDK_ROOT").filter(|s| !s.is_empty()) {
        candidates.push(PathBuf::from(r));
    }
    if let Some(home) = home_dir {
        candidates.push(home.join("Library/Android/sdk"));
        candidates.push(home.join("Android/Sdk"));
    }
    for root in candidates {
        let adb = root.join("platform-tools/adb");
        let emulator = root.join("emulator/emulator");
        if exists(&adb) && exists(&emulator) {
            return Ok(AndroidSdkPaths { sdk_root: root, adb, emulator });
        }
    }
    Err("Android SDK not found. Install Android Studio or set ANDROID_HOME.".to_string())
}

/// Where the Android SDK is and which of its tools are installed (`AndroidSdk`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AndroidSdk {
    pub root: Option<PathBuf>,
    pub adb: bool,
    pub emulator: bool,
    pub avdmanager: bool,
    pub legacy_avdmanager: bool,
}

fn env_text<'a>(env: &'a HashMap<String, String>, key: &str) -> Option<&'a str> {
    env.get(key).map(|value| value.trim()).filter(|value| !value.is_empty())
}

/// Finds the Android SDK: `ANDROID_HOME` or `ANDROID_SDK_ROOT` when set, else the Android Studio
/// default, else the SDK that owns an `adb` on PATH. Only existence checks; nothing is run.
pub fn find_android_sdk(
    env: &HashMap<String, String>,
    path_exists: impl Fn(&Path) -> bool,
    real_path: impl Fn(&Path) -> Option<PathBuf>,
) -> AndroidSdk {
    let explicit = env_text(env, "ANDROID_HOME").or_else(|| env_text(env, "ANDROID_SDK_ROOT"));
    let candidates = if let Some(root) = explicit {
        vec![PathBuf::from(root)]
    } else {
        let home = PathBuf::from(env.get("HOME").map(String::as_str).unwrap_or_default());
        let mut found = vec![home.join("Library/Android/sdk"), home.join("Android/Sdk")];
        let path = env.get("PATH").map(String::as_str).unwrap_or_default();
        for directory in path.split(':').filter(|directory| !directory.is_empty()) {
            let adb = real_path(&Path::new(directory).join("adb"));
            found.extend(adb.as_deref().and_then(Path::parent).and_then(Path::parent).map(Path::to_path_buf));
        }
        found
    };
    for root in candidates {
        let adb = path_exists(&root.join("platform-tools/adb"));
        let emulator = path_exists(&root.join("emulator/emulator"));
        if explicit.is_some() || adb || emulator {
            let avdmanager = path_exists(&root.join("cmdline-tools/latest/bin/avdmanager"));
            let legacy_avdmanager = !avdmanager && path_exists(&root.join("tools/bin/avdmanager"));
            return AndroidSdk { root: Some(root), adb, emulator, avdmanager, legacy_avdmanager };
        }
    }
    AndroidSdk::default()
}

/// Why Android Emulators cannot run, or `None` when the SDK has everything the hub needs.
pub fn android_unavailable_reason(sdk: &AndroidSdk) -> Option<String> {
    let Some(root) = sdk.root.as_deref() else {
        return Some(
            "Android SDK not found. Install it with Android Studio, or set ANDROID_HOME to your SDK folder."
                .to_string(),
        );
    };
    let root = root.display();
    if !sdk.adb {
        return Some(format!(
            "Android SDK Platform-Tools are missing from {root}. Install them in Android Studio's SDK Manager."
        ));
    }
    if !sdk.emulator {
        return Some(format!("Android Emulator is missing from {root}. Install it in Android Studio's SDK Manager."));
    }
    if !sdk.avdmanager {
        return Some(if sdk.legacy_avdmanager {
            format!(
                "The Android SDK command-line tools in {root} are too old. Install Android SDK Command-line Tools (latest) in Android Studio's SDK Manager."
            )
        } else {
            format!(
                "Android SDK Command-line Tools (latest) are missing from {root}. Install them in Android Studio's SDK Manager."
            )
        });
    }
    None
}

/// Android Studio's bundled Java runtime, used when `JAVA_HOME` is unset: the hub runs
/// `avdmanager`, which needs Java, before it boots an emulator. Only existence checks.
pub fn find_android_studio_java(env: &HashMap<String, String>, path_exists: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    if env_text(env, "JAVA_HOME").is_some() {
        return None;
    }
    let home = env.get("HOME").map(String::as_str).unwrap_or_default();
    [PathBuf::from("/Applications/Android Studio.app"), Path::new(home).join("Applications/Android Studio.app")]
        .into_iter()
        .map(|app| app.join("Contents/jbr/Contents/Home"))
        .find(|java_home| path_exists(&java_home.join("bin/java")))
}

/// The hub and every host command see the SDK: `ANDROID_HOME` set and its tools first on PATH,
/// plus Java when found.
pub fn android_sdk_env(
    env: &HashMap<String, String>,
    root: Option<&Path>,
    java_home: Option<&Path>,
) -> HashMap<String, String> {
    let mut next = env.clone();
    let Some(root) = root else {
        return next;
    };
    let mut entries = vec![root.join("platform-tools"), root.join("emulator")];
    if let Some(java_home) = java_home {
        entries.push(java_home.join("bin"));
        next.insert("JAVA_HOME".to_string(), java_home.to_string_lossy().to_string());
    }
    let entries: Vec<String> = entries.iter().map(|entry| entry.to_string_lossy().to_string()).collect();
    let entries: Vec<&str> = entries.iter().map(String::as_str).collect();
    next.insert("ANDROID_HOME".to_string(), root.to_string_lossy().to_string());
    next.insert("PATH".to_string(), prepend_path_entries(&entries, env.get("PATH").map(String::as_str)));
    next
}

/// Whether `command` runs agent-device's daemon entry (`dist/src/daemon.js` or
/// `dist/src/internal/daemon.js`) from one of `install_dirs`, rather than its CLI or any other script.
pub fn is_installed_daemon_command(command: &str, install_dirs: &[PathBuf]) -> bool {
    let command = command.replace('\\', "/");
    install_dirs.iter().any(|dir| {
        let prefix = format!("{}/", dir.to_string_lossy().replace('\\', "/"));
        command.match_indices(&prefix).any(|(at, _)| {
            let rest = &command[at + prefix.len()..];
            let script = rest.split(|c: char| c.is_whitespace() || c == '"' || c == '\'').next().unwrap_or_default();
            ["dist/src/daemon.js", "dist/src/internal/daemon.js"].iter().any(|entry| script.ends_with(entry))
        })
    })
}

/// The identity agent-device records for its daemon: the pid and its `ps -o lstart=` start time.
pub fn parse_daemon_process(text: &str) -> Option<(u32, Option<String>)> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    let pid = value.get("pid")?.as_u64().and_then(|pid| u32::try_from(pid).ok()).filter(|pid| *pid > 0)?;
    let started = value.get("processStartTime").and_then(serde_json::Value::as_str).map(|s| s.trim().to_string());
    Some((pid, started))
}

/// Checks whether a stale hub pid record belongs to `expo-device-hub` on the recorded port.
pub fn is_stale_hub_process(ps_command: &str, entry_path: &str, port: u16) -> bool {
    !ps_command.is_empty() && ps_command.contains(entry_path) && ps_command.contains(&port.to_string())
}

/// Evaluates per-platform availability on the local host (macOS iOS + Android).
pub fn evaluate_local_platforms(
    is_macos: bool,
    xcode_ok: Result<(), String>,
    android_ok: Result<(), String>,
) -> Vec<DevicePlatformAvailability> {
    let ios = if !is_macos {
        DevicePlatformAvailability {
            platform: DevicePlatform::Ios,
            available: false,
            reason: Some("iOS Simulators require macOS with Xcode.".to_string()),
        }
    } else {
        match xcode_ok {
            Ok(()) => DevicePlatformAvailability { platform: DevicePlatform::Ios, available: true, reason: None },
            Err(r) => DevicePlatformAvailability { platform: DevicePlatform::Ios, available: false, reason: Some(r) },
        }
    };
    let android = match android_ok {
        Ok(()) => DevicePlatformAvailability { platform: DevicePlatform::Android, available: true, reason: None },
        Err(r) => DevicePlatformAvailability { platform: DevicePlatform::Android, available: false, reason: Some(r) },
    };
    vec![ios, android]
}

/// State machine for the local device host lifecycle (start/stop generation fencing, backoff, status).
#[derive(Debug, Clone)]
pub struct LocalDeviceHostState {
    pub status: DeviceHostStatus,
    pub detail: Option<String>,
    pub generation: u64,
    pub hub_port: Option<u16>,
    pub running_hub_version: Option<String>,
    pub backoff_ms: u64,
    pub started_at_ms: Option<u64>,
    pub platforms: Vec<DevicePlatformAvailability>,
}

impl Default for LocalDeviceHostState {
    fn default() -> Self {
        Self {
            status: DeviceHostStatus::Stopped,
            detail: None,
            generation: 0,
            hub_port: None,
            running_hub_version: None,
            backoff_ms: 0,
            started_at_ms: None,
            platforms: Vec::new(),
        }
    }
}

impl LocalDeviceHostState {
    pub fn begin_start(&mut self, needs_install: bool, allow_install: bool) -> Result<u64, String> {
        if needs_install && !allow_install {
            return Err("Simulator helpers are not installed yet.".to_string());
        }
        self.generation += 1;
        self.status = if needs_install { DeviceHostStatus::Installing } else { DeviceHostStatus::Starting };
        self.detail = None;
        Ok(self.generation)
    }

    pub fn publish_ready(&mut self, gen_id: u64, port: u16, version: &str, now_ms: u64) -> bool {
        if gen_id != self.generation {
            return false;
        }
        self.status = DeviceHostStatus::Ready;
        self.detail = None;
        self.hub_port = Some(port);
        self.running_hub_version = Some(version.to_string());
        self.started_at_ms = Some(now_ms);
        true
    }

    pub fn stop(&mut self) {
        self.generation += 1;
        self.status = DeviceHostStatus::Stopped;
        self.detail = None;
        self.hub_port = None;
        self.running_hub_version = None;
        self.backoff_ms = 0;
        self.started_at_ms = None;
    }

    pub fn record_crash(&mut self, gen_id: u64, now_ms: u64, detail: String) -> Option<u64> {
        if gen_id != self.generation {
            return None;
        }
        let uptime = self.started_at_ms.map(|s| now_ms.saturating_sub(s)).unwrap_or(0);
        self.backoff_ms = next_restart_backoff_ms(self.backoff_ms, uptime);
        self.status = DeviceHostStatus::Error;
        self.detail = Some(detail);
        self.hub_port = None;
        self.started_at_ms = None;
        Some(self.backoff_ms)
    }

    pub fn mark_unavailable(&mut self, reason: String) {
        self.generation += 1;
        self.status = DeviceHostStatus::Unavailable;
        self.detail = Some(reason);
        self.hub_port = None;
    }
}
