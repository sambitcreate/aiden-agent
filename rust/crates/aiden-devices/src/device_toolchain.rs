//! Pinned npm installs and Node/npm resolution for simulator helpers (`expo-device-hub`, `agent-device`).
//! Port of `main/services/devices/device-toolchain.ts`.

use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

use aiden_core::spawn_lock::SpawnLocked as _;
use regex::Regex;
use std::sync::LazyLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolSpec {
    pub name: &'static str,
    pub version: &'static str,
    pub entry: &'static [&'static str],
}

pub const DEVICE_HUB: ToolSpec =
    ToolSpec { name: "expo-device-hub", version: "0.12.0", entry: &["dist", "server", "cli.mjs"] };

pub const AGENT_DEVICE: ToolSpec =
    ToolSpec { name: "agent-device", version: "0.21.12", entry: &["bin", "agent-device.mjs"] };

pub const DEVICE_TOOL_INSTALL_TIMEOUT_MS: u64 = 10 * 60_000;
pub const NODE_REQUIRED_REASON: &str =
    "Simulator helpers require Node.js 22 or newer. Install Node.js and make sure node is on PATH, then retry.";

const SENTINEL: &str = ".install-complete";
const STDERR_LIMIT: usize = 16_384;
const LOGIN_SHELL_MAX_BYTES: usize = 16_384;
const FALLBACK_DIRS: &[&str] = &["/opt/homebrew/bin", "/usr/local/bin"];

static VERSION_DIR_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[0-9]+\.[0-9]+\.[0-9]+(?:-[a-zA-Z0-9.-]+)?$").unwrap_or_else(|_| unreachable!("static regex"))
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceToolPaths {
    pub install_dir: PathBuf,
    pub entry_path: PathBuf,
    pub sentinel: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NpmResult {
    pub code: i32,
    pub stderr: String,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("Installing {tool} failed while {step}{}.", exit_code.map(|c| format!(" (exit code {c})")).unwrap_or_default())]
pub struct DeviceToolchainInstallError {
    pub tool: String,
    pub step: String,
    pub exit_code: Option<i32>,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{NODE_REQUIRED_REASON}")]
pub struct DeviceNodeUnavailableError;

pub fn device_tool_paths(base_dir: &Path, spec: ToolSpec) -> DeviceToolPaths {
    let install_dir = base_dir.join("tools").join(spec.name).join(spec.version);
    let mut entry_path = install_dir.join("node_modules").join(spec.name);
    for seg in spec.entry {
        entry_path.push(seg);
    }
    let sentinel = install_dir.join(SENTINEL);
    DeviceToolPaths { install_dir, entry_path, sentinel }
}

pub fn is_tool_installed(base_dir: &Path, spec: ToolSpec) -> bool {
    let paths = device_tool_paths(base_dir, spec);
    match fs::read_to_string(&paths.sentinel) {
        Ok(sentinel) => sentinel.trim() == spec.version && paths.entry_path.exists(),
        Err(_) => false,
    }
}

/// Completed installs on disk, read without downloading or starting either tool.
pub fn installed_tool_versions(base_dir: &Path, spec: ToolSpec) -> Vec<String> {
    let dir = base_dir.join("tools").join(spec.name);
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut versions = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(version) = name.to_str() else {
            continue;
        };
        if !VERSION_DIR_PATTERN.is_match(version) {
            continue;
        }
        let install_dir = dir.join(version);
        let sentinel_ok = fs::read_to_string(install_dir.join(SENTINEL)).map(|s| s.trim() == version).unwrap_or(false);
        let mut entry_path = install_dir.join("node_modules").join(spec.name);
        for seg in spec.entry {
            entry_path.push(seg);
        }
        if sentinel_ok && entry_path.exists() {
            versions.push(version.to_string());
        }
    }
    versions.sort();
    versions
}

pub trait NpmRunner: Send + Sync {
    fn run(&self, args: &[String], timeout_ms: u64) -> Result<NpmResult, String>;
}

impl<F> NpmRunner for F
where
    F: Fn(&[String], u64) -> Result<NpmResult, String> + Send + Sync,
{
    fn run(&self, args: &[String], timeout_ms: u64) -> Result<NpmResult, String> {
        (self)(args, timeout_ms)
    }
}

fn install_tool_inner(
    base_dir: &Path,
    spec: ToolSpec,
    run_npm: &dyn NpmRunner,
) -> Result<PathBuf, DeviceToolchainInstallError> {
    let paths = device_tool_paths(base_dir, spec);
    if is_tool_installed(base_dir, spec) {
        return Ok(paths.entry_path);
    }

    let fail = |step: &str, exit_code: Option<i32>, detail: Option<String>| DeviceToolchainInstallError {
        tool: spec.name.to_string(),
        step: step.to_string(),
        exit_code,
        detail,
    };

    let parent_dir = paths.install_dir.parent().ok_or_else(|| fail("preparing the install directory", None, None))?;

    if paths.install_dir.exists() {
        fs::remove_dir_all(&paths.install_dir)
            .map_err(|e| fail("removing an incomplete install", None, Some(e.to_string())))?;
    }
    fs::create_dir_all(parent_dir).map_err(|e| fail("preparing the install directory", None, Some(e.to_string())))?;

    let staging_dir = parent_dir.join(format!(".staging-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&staging_dir).map_err(|e| fail("preparing the install directory", None, Some(e.to_string())))?;

    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            drop(fs::remove_dir_all(&self.0));
        }
    }
    let _cleanup = Cleanup(staging_dir.clone());

    let args = vec![
        "install".to_string(),
        "--prefix".to_string(),
        staging_dir.to_string_lossy().to_string(),
        "--no-fund".to_string(),
        "--no-audit".to_string(),
        "--ignore-scripts=false".to_string(),
        format!("{}@{}", spec.name, spec.version),
    ];

    let result =
        run_npm.run(&args, DEVICE_TOOL_INSTALL_TIMEOUT_MS).map_err(|e| fail("running npm install", None, Some(e)))?;

    if result.code != 0 {
        return Err(fail("running npm install", Some(result.code), Some(result.stderr)));
    }

    let mut staged_entry = staging_dir.join("node_modules").join(spec.name);
    for seg in spec.entry {
        staged_entry.push(seg);
    }
    if !staged_entry.exists() {
        return Err(fail("verifying the installed entry point", None, None));
    }

    fs::write(staging_dir.join(SENTINEL), format!("{}\n", spec.version))
        .map_err(|e| fail("recording the completed install", None, Some(e.to_string())))?;

    if let Err(e) = fs::rename(&staging_dir, &paths.install_dir)
        && !is_tool_installed(base_dir, spec)
    {
        return Err(fail("publishing the install", None, Some(e.to_string())));
    }

    Ok(paths.entry_path)
}

type SharedInstallOutcome = Result<PathBuf, DeviceToolchainInstallError>;

struct InflightSlot {
    done: Mutex<Option<SharedInstallOutcome>>,
    cvar: Condvar,
}

fn inflight_map() -> &'static Mutex<HashMap<String, Arc<InflightSlot>>> {
    static MAP: OnceLock<Mutex<HashMap<String, Arc<InflightSlot>>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn install_queue_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

/// Installs `spec` if needed and returns its entry path.
/// Concurrent callers for the same tool share one install; installs of different tools serialize.
pub fn ensure_tool(
    base_dir: &Path,
    spec: ToolSpec,
    run_npm: &dyn NpmRunner,
) -> Result<PathBuf, DeviceToolchainInstallError> {
    let key = format!("{}\0{}@{}", base_dir.display(), spec.name, spec.version);
    let (slot, is_owner) = {
        let mut map = inflight_map().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = map.get(&key) {
            (Arc::clone(existing), false)
        } else {
            let s = Arc::new(InflightSlot { done: Mutex::new(None), cvar: Condvar::new() });
            map.insert(key.clone(), Arc::clone(&s));
            (s, true)
        }
    };

    if !is_owner {
        let mut guard = slot.done.lock().unwrap_or_else(|e| e.into_inner());
        while guard.is_none() {
            guard = slot.cvar.wait(guard).unwrap_or_else(|e| e.into_inner());
        }
        return guard.clone().unwrap_or_else(|| {
            Err(DeviceToolchainInstallError {
                tool: spec.name.to_string(),
                step: "waiting for install".to_string(),
                exit_code: None,
                detail: Some("install waiter was empty".to_string()),
            })
        });
    }

    let outcome = {
        let _q = install_queue_lock().lock().unwrap_or_else(|e| e.into_inner());
        install_tool_inner(base_dir, spec, run_npm)
    };

    {
        let mut guard = slot.done.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(outcome.clone());
        slot.cvar.notify_all();
    }
    inflight_map().lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
    outcome
}

// ---------------------------------------------------------------------------
// PATH & Node/npm resolution
// ---------------------------------------------------------------------------

pub fn prepend_path_entries(entries: &[&str], current_path: Option<&str>) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for entry in entries {
        if !entry.is_empty() && !parts.contains(entry) {
            parts.push(entry);
        }
    }
    if let Some(cur) = current_path {
        for seg in cur.split(':') {
            if !seg.is_empty() && !parts.contains(&seg) {
                parts.push(seg);
            }
        }
    }
    parts.join(":")
}

pub fn device_node_environment(env: &HashMap<String, String>, node_path: &Path) -> HashMap<String, String> {
    let mut out = env.clone();
    out.remove("ELECTRON_RUN_AS_NODE");
    let dir = node_path.parent().map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
    let new_path = prepend_path_entries(&[dir.as_str()], env.get("PATH").map(String::as_str));
    out.insert("PATH".to_string(), new_path);
    out
}

pub trait ExecutableResolutionDeps {
    fn env(&self) -> &HashMap<String, String>;
    fn is_executable(&mut self, path: &str) -> bool;
    fn login_shell_lookup(&mut self, shell: &str, name: &str) -> Result<Option<String>, String>;
}

fn resolve_executable<D: ExecutableResolutionDeps>(name: &str, deps: &mut D) -> Option<String> {
    let path_var = deps.env().get("PATH").cloned().unwrap_or_default();
    for dir in path_var.split(':') {
        if dir.is_empty() || !dir.starts_with('/') {
            continue;
        }
        let candidate = format!("{}/{name}", dir.trim_end_matches('/'));
        if deps.is_executable(&candidate) {
            return Some(candidate);
        }
    }

    if let Some(shell) = deps.env().get("SHELL").cloned().filter(|s| s.starts_with('/'))
        && let Ok(Some(output)) = deps.login_shell_lookup(&shell, name)
    {
        for line in output.lines().rev() {
            let trimmed = line.trim();
            if trimmed.starts_with('/') && deps.is_executable(trimmed) {
                return Some(trimmed.to_string());
            }
        }
    }

    for dir in FALLBACK_DIRS {
        let candidate = format!("{dir}/{name}");
        if deps.is_executable(&candidate) {
            return Some(candidate);
        }
    }

    None
}

pub fn resolve_npm<D: ExecutableResolutionDeps>(deps: &mut D) -> Option<String> {
    resolve_executable("npm", deps)
}

pub fn resolve_device_node<D: ExecutableResolutionDeps>(deps: &mut D) -> Option<String> {
    resolve_executable("node", deps)
}

pub fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    meta.is_file() && (meta.permissions().mode() & 0o111) != 0
}

fn same_file_identity(a: &Path, b: &Path) -> bool {
    let (Ok(ma), Ok(mb)) = (fs::metadata(a), fs::metadata(b)) else {
        return false;
    };
    ma.dev() == mb.dev() && ma.ino() == mb.ino()
}

/// Validates a standalone Node.js >= 22 executable, rejecting the app binary (including symlinks/hardlinks)
/// without executing it.
pub fn is_device_node_executable(
    candidate: &Path,
    env: &HashMap<String, String>,
    app_executable: Option<&Path>,
    is_electron: bool,
) -> bool {
    if !is_executable_file(candidate) {
        return false;
    }
    if is_electron
        && let Some(app) = app_executable
        && (candidate == app || same_file_identity(candidate, app))
    {
        return false;
    }

    let mut cmd = Command::new(candidate);
    cmd.args([
        "-e",
        "console.log(JSON.stringify({node:process.versions.node,electron:Boolean(process.versions.electron)}))",
    ]);
    cmd.env_clear();
    for (k, v) in env {
        if k != "ELECTRON_RUN_AS_NODE" {
            cmd.env(k, v);
        }
    }
    let Some(output) = probe_output(&mut cmd, NODE_PROBE_MAX_BYTES, TOOL_PROBE_TIMEOUT) else {
        return false;
    };
    let Ok(text) = String::from_utf8(output) else {
        return false;
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(text.trim()) else {
        return false;
    };
    if val.get("electron").and_then(|v| v.as_bool()) != Some(false) {
        return false;
    }
    let Some(node_ver) = val.get("node").and_then(|v| v.as_str()) else {
        return false;
    };
    let Some(major_str) = node_ver.split('.').next() else {
        return false;
    };
    major_str.parse::<u32>().is_ok_and(|m| m >= 22)
}

/// How long a login shell or a Node candidate may take to answer.
const TOOL_PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const NODE_PROBE_MAX_BYTES: usize = 4_096;

/// Runs a short probe and returns its output, or `None` when it fails, prints more than
/// `max_bytes`, or is still running after `timeout` (it is then killed).
fn probe_output(cmd: &mut Command, max_bytes: usize, timeout: Duration) -> Option<Vec<u8>> {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = cmd.spawn_locked().ok()?;
    let stdout = child.stdout.take()?;
    let (sender, output) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let limit = u64::try_from(max_bytes).unwrap_or(u64::MAX).saturating_add(1);
        let read = stdout.take(limit).read_to_end(&mut bytes);
        drop(sender.send(read.ok().map(|_| bytes)));
    });
    let bytes = output.recv_timeout(timeout).ok().flatten().filter(|bytes| bytes.len() <= max_bytes);
    if bytes.is_none() {
        drop(child.kill());
    }
    // Its output is closed (or it was killed), so the exit follows at once.
    let status = child.wait().ok()?;
    bytes.filter(|_| status.success())
}

/// Runs `<shell> -ilc "command -v <name>"`, returning `None` if output exceeds `max_bytes`, it fails,
/// or it takes more than five seconds.
pub fn login_shell_command_lookup(
    shell: &str,
    name: &str,
    env: &HashMap<String, String>,
    max_bytes: usize,
) -> Option<String> {
    login_shell_command_lookup_within(shell, name, env, max_bytes, TOOL_PROBE_TIMEOUT)
}

/// [`login_shell_command_lookup`] with the caller's own deadline.
pub fn login_shell_command_lookup_within(
    shell: &str,
    name: &str,
    env: &HashMap<String, String>,
    max_bytes: usize,
    timeout: Duration,
) -> Option<String> {
    let mut cmd = Command::new(shell);
    cmd.args(["-ilc", &format!("command -v {name}")]);
    cmd.env_clear();
    for (k, v) in env {
        cmd.env(k, v);
    }
    String::from_utf8(probe_output(&mut cmd, max_bytes, timeout)?).ok()
}

pub fn default_login_shell_lookup(shell: &str, name: &str, env: &HashMap<String, String>) -> Option<String> {
    login_shell_command_lookup(shell, name, env, LOGIN_SHELL_MAX_BYTES)
}

/// What one npm run may print; only the end of its errors is shown.
const NPM_MAX_BYTES: u64 = 64 * 1024 * 1024;

/// Runs the resolved npm with its own directory first on PATH, without any empty PATH entries.
pub fn run_npm_process(
    npm_path: &Path,
    args: &[String],
    env: &HashMap<String, String>,
    timeout_ms: u64,
) -> Result<NpmResult, String> {
    let npm_dir = npm_path.parent().map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
    let mut child_env = env.clone();
    child_env
        .insert("PATH".to_string(), prepend_path_entries(&[npm_dir.as_str()], env.get("PATH").map(String::as_str)));
    child_env.insert("npm_config_update_notifier".to_string(), "false".to_string());

    let mut cmd = Command::new(npm_path);
    cmd.args(args);
    cmd.env_clear();
    cmd.envs(child_env);

    let output = aiden_core::bounded_output(&mut cmd, Duration::from_millis(timeout_ms), NPM_MAX_BYTES)
        .map_err(|e| e.to_string())?;
    let stderr_full = String::from_utf8_lossy(&output.stderr).to_string();
    let stderr = if stderr_full.len() > STDERR_LIMIT {
        stderr_full[stderr_full.len() - STDERR_LIMIT..].to_string()
    } else {
        stderr_full
    };
    // `code ?? (signal ? 124 : 1)`: a run stopped at its time limit was ended by a signal.
    Ok(NpmResult { code: output.status.and_then(|status| status.code()).unwrap_or(124), stderr })
}
