//! Node.js and package manager resolution for detected apps
//! (`main/services/design-canvas/app-server/app-toolchain.ts` + `main/services/node-toolchain.ts`).

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex};
use std::thread;
use std::time::Duration;

use aiden_core::{Clock, SystemClock, spawn_lock};
use aiden_design_core::design_app::{DESIGN_NODE_MIN_MAJOR, PackageManagerName, ToolchainProblem};
use serde_json::Value;

use super::server_core::{PackageManagerInfo, node_command_environment};

const TOOL_PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const NODE_PROBE_MAX_BYTES: usize = 4_096;
const TOOL_COMMANDS: [&str; 5] = ["node", "npm", "pnpm", "yarn", "bun"];

fn current_platform_str() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "darwin"
    }
    #[cfg(target_os = "linux")]
    {
        "linux"
    }
    #[cfg(target_os = "windows")]
    {
        "win32"
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        std::env::consts::OS
    }
}

fn default_login_shell() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "/bin/zsh"
    }
    #[cfg(not(target_os = "macos"))]
    {
        "/bin/bash"
    }
}

/// Spawns `cmd` holding `spawn_lock` ONLY across `spawn()`, then reads stdout/stderr
/// outside the lock with a strict timeout and output cap, killing and reaping the child
/// on timeout or overflow.
fn exec_bounded_spawn_locked(cmd: &mut Command, timeout: Duration, max_bytes: usize) -> Option<Vec<u8>> {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = spawn_lock::spawn(cmd).ok()?;

    let overflowed = Arc::new(AtomicBool::new(false));
    let signal = Arc::new((Mutex::new(0usize), Condvar::new()));
    let stdout_buf = Arc::new(Mutex::new(Vec::new()));

    let spawn_reader = |mut stream: Box<dyn Read + Send>,
                        capture: Option<Arc<Mutex<Vec<u8>>>>,
                        overflow: Arc<AtomicBool>,
                        sig: Arc<(Mutex<usize>, Condvar)>| {
        thread::spawn(move || {
            let mut chunk = [0u8; 4096];
            let mut total = 0usize;
            loop {
                match stream.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        total = total.saturating_add(n);
                        if total > max_bytes {
                            overflow.store(true, Ordering::Release);
                            break;
                        }
                        if let Some(ref buf) = capture {
                            let mut guard = buf.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                            guard.extend_from_slice(&chunk[..n]);
                        }
                    }
                }
            }
            let (lock, cvar) = &*sig;
            let mut done = lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            *done += 1;
            cvar.notify_all();
        })
    };

    let mut expected_readers = 0usize;
    let stdout_handle = child.stdout.take().map(|s| {
        expected_readers += 1;
        spawn_reader(Box::new(s), Some(Arc::clone(&stdout_buf)), Arc::clone(&overflowed), Arc::clone(&signal))
    });
    let stderr_handle = child.stderr.take().map(|s| {
        expected_readers += 1;
        spawn_reader(Box::new(s), None, Arc::clone(&overflowed), Arc::clone(&signal))
    });

    let clock = SystemClock::new();
    let deadline = clock.monotonic() + timeout;
    let kill_and_reap = |c: &mut std::process::Child| {
        let _ = c.kill().ok();
        let _ = c.wait().ok();
    };

    let status = loop {
        if overflowed.load(Ordering::Acquire) {
            kill_and_reap(&mut child);
            return None;
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                let Some(remaining) = deadline.checked_sub(clock.monotonic()).filter(|d| !d.is_zero()) else {
                    kill_and_reap(&mut child);
                    return None;
                };
                let (lock, cvar) = &*signal;
                let guard = lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if !overflowed.load(Ordering::Acquire) {
                    let _ = cvar.wait_timeout(guard, remaining.min(Duration::from_millis(10))).ok();
                }
            }
            Err(_) => {
                kill_and_reap(&mut child);
                return None;
            }
        }
    };

    // Wait for pipe readers to finish within the remaining deadline.
    let (lock, cvar) = &*signal;
    let mut done = lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    while *done < expected_readers {
        let remaining = deadline.checked_sub(clock.monotonic()).filter(|d| !d.is_zero())?;
        let (guard, _) = cvar.wait_timeout(done, remaining).unwrap_or_else(std::sync::PoisonError::into_inner);
        done = guard;
    }
    drop(done);

    if let Some(h) = stdout_handle {
        let _ = h.join().ok();
    }
    if let Some(h) = stderr_handle {
        let _ = h.join().ok();
    }
    if overflowed.load(Ordering::Acquire) || !status.success() {
        return None;
    }
    let out = stdout_buf.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
    Some(out)
}

/// Resolved app toolchain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppToolchain {
    /// Both Node >= 22 and the declared package manager were found.
    Ok {
        /// Path to standalone Node executable.
        node: String,
        /// Declared package manager name.
        manager_name: PackageManagerName,
        /// Path to package manager executable.
        manager_path: String,
    },
    /// Toolchain problem.
    Err(ToolchainProblem),
}

/// Standalone Node resolution result (6a).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesignNodeResolution {
    /// Resolved standalone Node path and exact semver version.
    Ok {
        /// Executable path.
        node: String,
        /// Semver version (`"22.23.4"`).
        version: String,
    },
    /// Usable Node >= 22 not found.
    NodeMissing,
}

/// Shared cache of validated login-shell answers.
#[derive(Debug, Clone, Default)]
pub struct ExecutableCache {
    inner: Arc<Mutex<HashMap<String, String>>>,
}

impl ExecutableCache {
    /// Create a fresh empty cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Look up a cached path.
    pub fn get(&self, key: &str) -> Option<String> {
        self.inner.lock().ok().and_then(|g| g.get(key).cloned())
    }

    /// Store a validated path.
    pub fn set(&self, key: &str, path: String) {
        if let Ok(mut g) = self.inner.lock() {
            g.insert(key.to_owned(), path);
        }
    }

    /// Remove one entry.
    pub fn delete(&self, key: &str) {
        if let Ok(mut g) = self.inner.lock() {
            g.remove(key);
        }
    }

    /// Clear all cached answers.
    pub fn clear(&self) {
        if let Ok(mut g) = self.inner.lock() {
            g.clear();
        }
    }
}

/// Lookup callback returning raw stdout for a command name.
pub type ShellLookupFn = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// Version reader callback for standalone Node.
pub type ReadVersionFn<'a> = &'a (dyn Fn(&str) -> Option<String> + Send + Sync);

/// Injectable executable lookup dependencies.
pub struct ExecutableResolutionDeps {
    /// Environment snapshot (`PATH`, `SHELL`, `HOME`, etc.).
    pub env: HashMap<String, String>,
    /// Predicate checking whether a candidate path is a usable executable.
    pub is_executable: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    /// Optional login-shell lookup returning raw stdout.
    pub login_shell_lookup: Option<ShellLookupFn>,
    /// Optional cache of validated login-shell answers (misses are never cached).
    pub cache: Option<ExecutableCache>,
}

/// True if `candidate` is an existing regular file executable by the current user (`access(X_OK)`).
pub fn is_executable_file(candidate: &str) -> bool {
    let Ok(meta) = fs::metadata(candidate) else { return false };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        rustix::fs::access(candidate, rustix::fs::Access::EXEC_OK).is_ok()
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn parse_exact_semver_major(version: &str) -> Option<u32> {
    let mut parts = version.split('.');
    let major = parts.next()?;
    let minor = parts.next()?;
    let patch = parts.next()?;
    if parts.next().is_some()
        || major.is_empty()
        || minor.is_empty()
        || patch.is_empty()
        || !major.bytes().all(|b| b.is_ascii_digit())
        || !minor.bytes().all(|b| b.is_ascii_digit())
        || !patch.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    major.parse::<u32>().ok()
}

fn clean_node_probe_env(env: &HashMap<String, String>, candidate: &str) -> BTreeMap<String, String> {
    let btree: BTreeMap<String, String> = env.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    let bin_dirs: Vec<String> =
        Path::new(candidate).parent().map(|p| vec![p.to_string_lossy().into_owned()]).unwrap_or_default();
    node_command_environment(&btree, &bin_dirs, current_platform_str())
}

/// True if `candidate` is an executable standalone Node (not Electron) with major >= `min_major`.
pub fn is_standalone_node_executable(candidate: &str, env: &HashMap<String, String>, min_major: u32) -> bool {
    if !is_executable_file(candidate) {
        return false;
    }
    let clean_env = clean_node_probe_env(env, candidate);
    let mut cmd = Command::new(candidate);
    cmd.args(["-p", "JSON.stringify({node:process.versions.node,electron:!!process.versions.electron})"]);
    cmd.env_clear();
    for (k, v) in &clean_env {
        cmd.env(k, v);
    }
    let Some(stdout_bytes) = exec_bounded_spawn_locked(&mut cmd, TOOL_PROBE_TIMEOUT, NODE_PROBE_MAX_BYTES) else {
        return false;
    };
    let stdout = String::from_utf8_lossy(&stdout_bytes);
    let line = stdout.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("");
    let Ok(val) = serde_json::from_str::<Value>(line.trim()) else { return false };
    let electron = val.get("electron").and_then(Value::as_bool);
    let Some(ver) = val.get("node").and_then(Value::as_str) else { return false };
    electron == Some(false) && parse_exact_semver_major(ver).is_some_and(|m| m >= min_major)
}

/// Login-shell `$SHELL -ilc "command -v <name>"` lookup bounded to `max_bytes` and 5 s.
pub fn login_shell_command_lookup(env: HashMap<String, String>, max_bytes: usize) -> ShellLookupFn {
    login_shell_command_lookup_within(env, max_bytes, TOOL_PROBE_TIMEOUT)
}

/// [`login_shell_command_lookup`] with the caller's own deadline.
pub fn login_shell_command_lookup_within(
    env: HashMap<String, String>,
    max_bytes: usize,
    timeout: Duration,
) -> ShellLookupFn {
    Arc::new(move |name: &str| {
        if !TOOL_COMMANDS.contains(&name) {
            return None;
        }
        let shell = env
            .get("SHELL")
            .map(String::as_str)
            .filter(|s| !s.is_empty() && Path::new(s).is_absolute())
            .map_or_else(|| default_login_shell().to_owned(), ToOwned::to_owned);
        let mut cmd = Command::new(&shell);
        cmd.args(["-ilc", &format!("command -v {name}")]);
        cmd.env_clear();
        for (k, v) in &env {
            if k != "ELECTRON_RUN_AS_NODE" {
                cmd.env(k, v);
            }
        }
        let stdout_bytes = exec_bounded_spawn_locked(&mut cmd, timeout, max_bytes)?;
        String::from_utf8(stdout_bytes).ok()
    })
}

fn homebrew_fallback_dirs() -> [&'static str; 2] {
    ["/opt/homebrew/bin", "/usr/local/bin"]
}

/// Resolve an executable matching `node-toolchain.ts` exact order:
/// 1. `PATH` (absolute entries only)
/// 2. Login shell (`SHELL` must be absolute, with cache keyed by `shell\0name`)
/// 3. Homebrew fallback locations (`/opt/homebrew/bin`, `/usr/local/bin`)
pub fn resolve_executable(name: &str, deps: &ExecutableResolutionDeps) -> Option<String> {
    if let Some(path_val) = deps.env.get("PATH") {
        for dir in path_val.split(':') {
            if !Path::new(dir).is_absolute() {
                continue;
            }
            let candidate = Path::new(dir).join(name);
            let s = candidate.to_string_lossy().into_owned();
            if (deps.is_executable)(&s) {
                return Some(s);
            }
        }
    }
    if let Some(shell) = deps.env.get("SHELL").map(String::as_str)
        && Path::new(shell).is_absolute()
    {
        let cache_key = format!("{shell}\0{name}");
        if let Some(cache) = &deps.cache
            && let Some(cached) = cache.get(&cache_key)
        {
            if (deps.is_executable)(&cached) {
                return Some(cached);
            }
            cache.delete(&cache_key);
        }
        if let Some(lookup) = &deps.login_shell_lookup
            && let Some(raw) = lookup(name)
        {
            for line in raw.lines().rev() {
                let trimmed = line.trim();
                if Path::new(trimmed).is_absolute() && (deps.is_executable)(trimmed) {
                    if let Some(cache) = &deps.cache {
                        cache.set(&cache_key, trimmed.to_owned());
                    }
                    return Some(trimmed.to_owned());
                }
            }
        }
    }
    for dir in homebrew_fallback_dirs() {
        let candidate = Path::new(dir).join(name);
        let s = candidate.to_string_lossy().into_owned();
        if (deps.is_executable)(&s) {
            return Some(s);
        }
    }
    None
}

/// Dependencies for [`resolve_app_toolchain`].
pub struct AppToolchainDeps {
    /// Resolver for standalone `node`.
    pub node: ExecutableResolutionDeps,
    /// Resolver for the package manager.
    pub manager: ExecutableResolutionDeps,
}

/// Resolve Node >= 22 and the app's declared package manager.
pub fn resolve_app_toolchain(package_manager: &PackageManagerInfo, deps: &AppToolchainDeps) -> AppToolchain {
    let Some(node) = resolve_executable("node", &deps.node) else {
        return AppToolchain::Err(ToolchainProblem::NodeMissing);
    };
    let Some(name) = package_manager.name else {
        if let Some(ref unsupported) = package_manager.unsupported {
            return AppToolchain::Err(ToolchainProblem::UnsupportedManager { manager: unsupported.clone() });
        }
        return AppToolchain::Err(ToolchainProblem::ManagerConflict {
            conflict: package_manager.conflict.clone().unwrap_or_default(),
            field: package_manager.field,
        });
    };
    let beside_node = Path::new(&node).parent().map(|p| p.join("npm").to_string_lossy().into_owned());
    let manager_path = if name == PackageManagerName::Npm
        && let Some(beside) = beside_node
        && (deps.manager.is_executable)(&beside)
    {
        Some(beside)
    } else {
        resolve_executable(name.as_str(), &deps.manager)
    };
    match manager_path {
        Some(path) => AppToolchain::Ok { node, manager_name: name, manager_path: path },
        None => AppToolchain::Err(ToolchainProblem::ManagerMissing { manager: name }),
    }
}

/// Runtime metadata for E2E overrides.
#[derive(Debug, Clone)]
pub struct DesignToolchainRuntime {
    /// True in packaged distribution builds (ignores E2E env knobs).
    pub is_packaged: bool,
    /// Environment snapshot.
    pub env: HashMap<String, String>,
}

/// Design mode's toolchain resolver, honoring `AIDEN_E2E_DESIGN_NODE_MISSING=1` when unpackaged.
pub fn resolve_design_toolchain(
    package_manager: &PackageManagerInfo,
    runtime: &DesignToolchainRuntime,
    deps: &AppToolchainDeps,
) -> AppToolchain {
    if !runtime.is_packaged && runtime.env.get("AIDEN_E2E_DESIGN_NODE_MISSING").map(String::as_str) == Some("1") {
        return AppToolchain::Err(ToolchainProblem::NodeMissing);
    }
    resolve_app_toolchain(package_manager, deps)
}

/// Parse `node -v` output (`"v22.23.4"` -> `"22.23.4"`).
pub fn parse_node_version_output(stdout: &str) -> Option<String> {
    let s = stdout.trim();
    let s = s.strip_prefix('v').unwrap_or(s);
    let mut parts = s.split('.');
    let major = parts.next()?;
    let minor = parts.next()?;
    let patch_raw = parts.next()?;
    let patch: String = patch_raw.chars().take_while(char::is_ascii_digit).collect();
    if major.is_empty()
        || minor.is_empty()
        || patch.is_empty()
        || !major.bytes().all(|b| b.is_ascii_digit())
        || !minor.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    Some(format!("{major}.{minor}.{patch}"))
}

/// Run `node -v` (bounded to 5 s and 4 KiB, outside `spawn_lock`) and parse its semver version.
pub fn read_node_version(node_path: &str, env: &HashMap<String, String>) -> Option<String> {
    let clean_env = clean_node_probe_env(env, node_path);
    let mut cmd = Command::new(node_path);
    cmd.arg("-v");
    cmd.env_clear();
    for (k, v) in &clean_env {
        cmd.env(k, v);
    }
    let stdout_bytes = exec_bounded_spawn_locked(&mut cmd, TOOL_PROBE_TIMEOUT, NODE_PROBE_MAX_BYTES)?;
    let text = String::from_utf8(stdout_bytes).ok()?;
    parse_node_version_output(&text)
}

static DESIGN_EXECUTABLE_CACHE: LazyLock<ExecutableCache> = LazyLock::new(ExecutableCache::new);
static DESIGN_NODE_VERSION_CACHE: LazyLock<Mutex<HashMap<String, String>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Resolve standalone Node >= 22 and its semver version without requiring a package manager.
pub fn resolve_design_node(
    runtime: &DesignToolchainRuntime,
    node_deps: Option<&ExecutableResolutionDeps>,
    read_version: Option<ReadVersionFn<'_>>,
) -> DesignNodeResolution {
    if !runtime.is_packaged && runtime.env.get("AIDEN_E2E_DESIGN_NODE_MISSING").map(String::as_str) == Some("1") {
        return DesignNodeResolution::NodeMissing;
    }
    let owned_default;
    let deps_ref = match node_deps {
        Some(d) => d,
        None => {
            owned_default = default_app_toolchain_deps(runtime.env.clone());
            &owned_default.node
        }
    };
    let Some(node) = resolve_executable("node", deps_ref) else {
        return DesignNodeResolution::NodeMissing;
    };
    if let Some(reader) = read_version {
        return match reader(&node) {
            Some(version) => DesignNodeResolution::Ok { node, version },
            None => DesignNodeResolution::NodeMissing,
        };
    }
    if let Ok(guard) = DESIGN_NODE_VERSION_CACHE.lock()
        && let Some(cached) = guard.get(&node)
    {
        return DesignNodeResolution::Ok { node, version: cached.clone() };
    }
    let Some(version) = read_node_version(&node, &runtime.env) else {
        return DesignNodeResolution::NodeMissing;
    };
    if let Ok(mut guard) = DESIGN_NODE_VERSION_CACHE.lock() {
        guard.insert(node.clone(), version.clone());
    }
    DesignNodeResolution::Ok { node, version }
}

/// Clear all remembered login-shell answers and cached Node versions.
pub fn clear_app_toolchain_cache() {
    DESIGN_EXECUTABLE_CACHE.clear();
    if let Ok(mut guard) = DESIGN_NODE_VERSION_CACHE.lock() {
        guard.clear();
    }
}

/// Default design toolchain resolvers sharing the process cache.
pub fn default_app_toolchain_deps(env: HashMap<String, String>) -> AppToolchainDeps {
    let login = login_shell_command_lookup(env.clone(), 16_384);
    let node_env = env.clone();
    AppToolchainDeps {
        node: ExecutableResolutionDeps {
            env: env.clone(),
            is_executable: Arc::new(move |candidate| {
                is_standalone_node_executable(candidate, &node_env, DESIGN_NODE_MIN_MAJOR)
            }),
            login_shell_lookup: Some(Arc::clone(&login)),
            cache: Some(DESIGN_EXECUTABLE_CACHE.clone()),
        },
        manager: ExecutableResolutionDeps {
            env,
            is_executable: Arc::new(is_executable_file),
            login_shell_lookup: Some(login),
            cache: Some(DESIGN_EXECUTABLE_CACHE.clone()),
        },
    }
}
