//! Consented `<userData>/design-board-runtime/<lockHash>/` runtime spec reader,
//! readiness verifier, waiter-isolated installer, and safe no-follow pruner
//! (`main/services/design-canvas/components/board-runtime-install.ts`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use aiden_design_core::design_app::{DesignAppProblem, PackageManagerName};
use aiden_fs::{WriteAtomic, WriteJson, write_json_atomic};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::AsyncReadExt;
use tokio::sync::watch;

use super::common::{
    BoardConsentPackage, CancellationToken, epoch_ms, hex_encode, is_path_inside, last_lines, normalize_lexical,
    resolve_path,
};

/// Exact npm command displayed in consent cards and run by the bundled runtime installer.
pub const BUNDLED_RUNTIME_INSTALL_COMMAND: &str = "npm ci --ignore-scripts --no-audit --no-fund";
/// Default install timeout (5 minutes).
pub const BUNDLED_RUNTIME_INSTALL_TIMEOUT_MS: u64 = 5 * 60_000;
/// Age threshold before stale `.tmp-*` folders are eligible for pruning (1 hour).
pub const BUNDLED_RUNTIME_STALE_TMP_AGE_MS: u64 = 60 * 60_000;

const STAMP_FILE: &str = ".aiden-runtime-complete.json";
const RUNNER_PKG_MAX_BYTES: u64 = 1024 * 1024;
const RUNNER_LOCK_MAX_BYTES: u64 = 4 * 1024 * 1024;
const STAMP_MAX_BYTES: u64 = 64 * 1024;
const TAIL_LINES: usize = 20;
const TAIL_CHARS: usize = 2_000;
const KILL_GRACE_MS: u64 = 2_000;
const PIPE_DRAIN_TIMEOUT_MS: u64 = 500;

/// Raw resource files materialized into the bundled runtime install directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BundledRunnerFiles {
    /// Contents of `package.json`.
    pub package_json: String,
    /// Contents of `package-lock.json`.
    pub package_lock_json: String,
    /// Contents of `.npmrc`.
    pub npmrc: String,
}

/// Validated bundled runner specification read from `resources/design-board-runner/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BundledRunnerSpec {
    /// First 16 hex chars of SHA-256 over manifest, lockfile, and `.npmrc`.
    pub lock_hash: String,
    /// Exact pinned packages (`vite`, `@vitejs/plugin-react`).
    pub packages: Vec<BoardConsentPackage>,
    /// Exact pinned Vite version.
    pub vite_version: String,
    /// Exact pinned `@vitejs/plugin-react` version.
    pub plugin_react_version: String,
    /// Optional `engines.node` requirement from `package-lock.json`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub engines_node: Option<String>,
    /// Raw files materialized during install.
    pub files: BundledRunnerFiles,
    /// Path to `shims/next` directory.
    pub shims_dir: PathBuf,
}

/// Resolved entries of a ready bundled runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundledRuntimeReadyInfo {
    /// Resolved Vite Node entrypoint.
    pub vite_entry: PathBuf,
    /// Resolved `@vitejs/plugin-react` entrypoint.
    pub react_plugin_entry: PathBuf,
    /// `<runtimeDir>/node_modules`.
    pub node_modules_dir: PathBuf,
}

/// Result of [`is_bundled_runtime_ready`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BundledRuntimeReadyResult {
    /// Stamped, version-verified, and confined.
    Ready(BundledRuntimeReadyInfo),
    /// Missing, unstamped, mismatched, or unconfined.
    NotReady,
}

/// Result of [`install_bundled_board_runtime`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BundledRuntimeInstallResult {
    /// Runtime is installed, stamped, and verified.
    Ok {
        /// Final runtime directory.
        runtime_dir: PathBuf,
        /// Resolved Vite Node entrypoint.
        vite_entry: PathBuf,
        /// Resolved `@vitejs/plugin-react` entrypoint.
        react_plugin_entry: PathBuf,
        /// `<runtimeDir>/node_modules`.
        node_modules_dir: PathBuf,
    },
    /// Installation failed or was interrupted.
    Err(DesignAppProblem),
}

/// Result of running `npm ci --ignore-scripts --no-audit --no-fund`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BundledNpmRunResult {
    /// Exited with code 0.
    Ok,
    /// Aborted via signal.
    Interrupted,
    /// Exceeded `timeout_ms`.
    InstallTimeout,
    /// Non-zero exit or spawn error.
    InstallFailed {
        /// Process exit code, if any.
        exit_code: Option<i32>,
        /// Bounded output tail.
        tail: String,
    },
}

/// Input passed to a custom or default [`BundledNpmRunner`].
#[derive(Debug, Clone)]
pub struct BundledNpmRunInput {
    /// Path to `npm` executable.
    pub npm: PathBuf,
    /// Working directory containing `package.json`, `package-lock.json`, `.npmrc`.
    pub cwd: PathBuf,
    /// Launch environment.
    pub env: BTreeMap<String, String>,
    /// Abort signal.
    pub signal: CancellationToken,
    /// Timeout in milliseconds.
    pub timeout_ms: u64,
}

/// Injectable `npm ci` runner callback.
pub type BundledNpmRunner =
    Arc<dyn Fn(BundledNpmRunInput) -> Pin<Box<dyn Future<Output = BundledNpmRunResult> + Send>> + Send + Sync>;

/// Resolves the bundled runner resource directory (`resources/design-board-runner/`).
pub fn design_board_runner_dir(is_packaged: bool, resources_path: &Path, app_path: &Path) -> PathBuf {
    if is_packaged {
        resources_path.join("design-board-runner")
    } else {
        app_path.join("resources").join("design-board-runner")
    }
}

/// E2E-only pre-installed `node_modules` override for bundled runtime tests.
/// Unconditionally ignored in packaged builds (`M3`).
pub fn e2e_design_board_node_modules(is_packaged: bool, env: &BTreeMap<String, String>) -> Option<PathBuf> {
    if is_packaged {
        return None;
    }
    let raw = env.get("AIDEN_E2E_DESIGN_BOARD_NODE_MODULES")?.trim();
    if raw.is_empty() {
        return None;
    }
    let path = PathBuf::from(raw);
    if !path.is_absolute() {
        return None;
    }
    Some(path)
}

/// Root folder `<userData>/design-board-runtime`.
pub fn bundled_runtime_root(user_data_dir: &Path) -> PathBuf {
    user_data_dir.join("design-board-runtime")
}

/// Target folder `<userData>/design-board-runtime/<lockHash>` (or `<lockHash>-e2e`).
pub fn bundled_runtime_dir(user_data_dir: &Path, lock_hash: &str, e2e: bool) -> PathBuf {
    let name = if e2e { format!("{lock_hash}-e2e") } else { lock_hash.to_owned() };
    bundled_runtime_root(user_data_dir).join(name)
}

fn read_regular_file_bounded(file_path: &Path, max_bytes: u64) -> Result<String, String> {
    let info = std::fs::symlink_metadata(file_path)
        .map_err(|_| format!("Invalid bundled runner file: {}", file_path.display()))?;
    if !info.is_file() || info.file_type().is_symlink() || info.len() > max_bytes {
        return Err(format!("Invalid bundled runner file: {}", file_path.display()));
    }
    let bytes = std::fs::read(file_path).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > max_bytes {
        return Err(format!("Bundled runner file exceeds size cap: {}", file_path.display()));
    }
    String::from_utf8(bytes).map_err(|e| e.to_string())
}

fn has_ignore_scripts_true(npmrc: &str) -> bool {
    for raw_line in npmrc.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=')
            && k.trim() == "ignore-scripts"
            && v.trim() == "true"
        {
            return true;
        }
    }
    false
}

fn is_exact_semver(value: &str) -> bool {
    let (core, pre) = match value.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (value, None),
    };
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() != 3 || parts.iter().any(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit())) {
        return false;
    }
    if let Some(p) = pre
        && (p.is_empty() || !p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-'))
    {
        return false;
    }
    true
}

/// Reads and validates `resources/design-board-runner/` (manifest, lockfile, `.npmrc`,
/// exact pins without React, `engines.node` from `package-lock.json`, and `shims/next`).
pub fn read_bundled_runner_spec(runner_dir: &Path) -> Result<BundledRunnerSpec, String> {
    let pkg_raw = read_regular_file_bounded(&runner_dir.join("package.json"), RUNNER_PKG_MAX_BYTES)?;
    let lock_raw = read_regular_file_bounded(&runner_dir.join("package-lock.json"), RUNNER_LOCK_MAX_BYTES)?;
    let npmrc_raw = read_regular_file_bounded(&runner_dir.join(".npmrc"), RUNNER_PKG_MAX_BYTES)?;

    if !has_ignore_scripts_true(&npmrc_raw) {
        return Err("Bundled runner .npmrc is missing ignore-scripts=true.".to_owned());
    }

    let pkg: serde_json::Value = serde_json::from_str(&pkg_raw).map_err(|e| e.to_string())?;
    if pkg.get("name").and_then(serde_json::Value::as_str) != Some("aiden-design-board-runner") {
        return Err("Bundled runner package.json has unexpected name.".to_owned());
    }
    let marker = pkg.get("aiden").and_then(|a| a.get("designBoardRunner")).and_then(serde_json::Value::as_i64);
    if marker != Some(1) {
        return Err("Bundled runner package.json is missing aiden.designBoardRunner marker.".to_owned());
    }

    for section in ["dependencies", "devDependencies", "optionalDependencies", "peerDependencies"] {
        if let Some(bag) = pkg.get(section).and_then(serde_json::Value::as_object)
            && (bag.contains_key("react") || bag.contains_key("react-dom"))
        {
            return Err(format!("Bundled runner package.json must not declare react or react-dom in {section}."));
        }
    }

    let deps = pkg.get("dependencies").and_then(serde_json::Value::as_object);
    let vite_version =
        deps.and_then(|d| d.get("vite")).and_then(serde_json::Value::as_str).unwrap_or_default().to_owned();
    let plugin_react_version = deps
        .and_then(|d| d.get("@vitejs/plugin-react"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_owned();
    if !is_exact_semver(&vite_version) || !is_exact_semver(&plugin_react_version) {
        return Err("Bundled runner package.json must pin exact vite and @vitejs/plugin-react versions.".to_owned());
    }

    let lock: serde_json::Value = serde_json::from_str(&lock_raw).map_err(|e| e.to_string())?;
    let engines_node = lock
        .get("packages")
        .and_then(|p| p.get("node_modules/vite"))
        .and_then(|v| v.get("engines"))
        .and_then(|e| e.get("node"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let shims_dir = runner_dir.join("shims").join("next");
    let shims_info = std::fs::symlink_metadata(&shims_dir)
        .map_err(|_| "Bundled runner shims/next directory is missing.".to_owned())?;
    if !shims_info.is_dir() || shims_info.file_type().is_symlink() {
        return Err("Bundled runner shims/next directory is missing.".to_owned());
    }

    let mut hasher = Sha256::new();
    hasher.update(pkg_raw.as_bytes());
    hasher.update(b"\0");
    hasher.update(lock_raw.as_bytes());
    hasher.update(b"\0");
    hasher.update(npmrc_raw.as_bytes());
    let full_hex = hex_encode(&hasher.finalize());
    let lock_hash = full_hex[..16.min(full_hex.len())].to_owned();

    Ok(BundledRunnerSpec {
        lock_hash,
        packages: vec![
            BoardConsentPackage { name: "vite".to_owned(), version: vite_version.clone() },
            BoardConsentPackage { name: "@vitejs/plugin-react".to_owned(), version: plugin_react_version.clone() },
        ],
        vite_version,
        plugin_react_version,
        engines_node,
        files: BundledRunnerFiles { package_json: pkg_raw, package_lock_json: lock_raw, npmrc: npmrc_raw },
        shims_dir,
    })
}

fn resolve_package_entry(pkg_dir: &Path, pkg_json: &serde_json::Value, fallbacks: &[&str]) -> Option<PathBuf> {
    let mut candidates: Vec<String> = Vec::new();
    if let Some(root_exp) = pkg_json.get("exports").and_then(|e| e.get(".")) {
        if let Some(s) = root_exp.as_str() {
            candidates.push(s.to_owned());
        } else if let Some(obj) = root_exp.as_object() {
            if let Some(imp) = obj.get("import").and_then(serde_json::Value::as_str) {
                candidates.push(imp.to_owned());
            }
            if let Some(def) = obj.get("default").and_then(serde_json::Value::as_str) {
                candidates.push(def.to_owned());
            }
        }
    }
    if let Some(m) = pkg_json.get("module").and_then(serde_json::Value::as_str) {
        candidates.push(m.to_owned());
    }
    if let Some(m) = pkg_json.get("main").and_then(serde_json::Value::as_str) {
        candidates.push(m.to_owned());
    }
    for fb in fallbacks {
        candidates.push((*fb).to_owned());
    }

    for rel in candidates {
        let abs = resolve_path(pkg_dir, &rel);
        if !is_path_inside(pkg_dir, &abs) {
            continue;
        }
        if abs.exists() {
            return Some(abs);
        }
    }
    None
}

/// Verifies a bundled runtime directory is stamped, matches the exact Vite &
/// `@vitejs/plugin-react` pins, and (in packaged builds) uses real non-symlinked
/// npm-installed modules strictly confined inside `runtime_dir` (`M3`, `S8`).
pub fn is_bundled_runtime_ready(
    runtime_dir: &Path,
    spec: &BundledRunnerSpec,
    is_packaged: bool,
) -> BundledRuntimeReadyResult {
    let Ok(dir_stat) = std::fs::symlink_metadata(runtime_dir) else {
        return BundledRuntimeReadyResult::NotReady;
    };
    if !dir_stat.is_dir() || dir_stat.file_type().is_symlink() {
        return BundledRuntimeReadyResult::NotReady;
    }

    let Ok(stamp_raw) = read_regular_file_bounded(&runtime_dir.join(STAMP_FILE), STAMP_MAX_BYTES) else {
        return BundledRuntimeReadyResult::NotReady;
    };
    let Ok(stamp) = serde_json::from_str::<serde_json::Value>(&stamp_raw) else {
        return BundledRuntimeReadyResult::NotReady;
    };
    if stamp.get("version").and_then(serde_json::Value::as_i64) != Some(1)
        || stamp.get("lockHash").and_then(serde_json::Value::as_str) != Some(spec.lock_hash.as_str())
    {
        return BundledRuntimeReadyResult::NotReady;
    }
    let Some(source) = stamp.get("source").and_then(serde_json::Value::as_str) else {
        return BundledRuntimeReadyResult::NotReady;
    };
    if source != "npm" && source != "e2e" {
        return BundledRuntimeReadyResult::NotReady;
    }
    if is_packaged && source != "npm" {
        return BundledRuntimeReadyResult::NotReady;
    }

    let node_modules_dir = runtime_dir.join("node_modules");
    let Ok(nm_stat) = std::fs::symlink_metadata(&node_modules_dir) else {
        return BundledRuntimeReadyResult::NotReady;
    };
    if is_packaged {
        if !nm_stat.is_dir() || nm_stat.file_type().is_symlink() {
            return BundledRuntimeReadyResult::NotReady;
        }
    } else if !nm_stat.is_dir() && !nm_stat.file_type().is_symlink() {
        return BundledRuntimeReadyResult::NotReady;
    }

    let vite_pkg_path = node_modules_dir.join("vite").join("package.json");
    let plugin_pkg_path = node_modules_dir.join("@vitejs").join("plugin-react").join("package.json");
    let Ok(vite_raw) = std::fs::read_to_string(&vite_pkg_path) else {
        return BundledRuntimeReadyResult::NotReady;
    };
    let Ok(plugin_raw) = std::fs::read_to_string(&plugin_pkg_path) else {
        return BundledRuntimeReadyResult::NotReady;
    };
    let Ok(vite_pkg) = serde_json::from_str::<serde_json::Value>(&vite_raw) else {
        return BundledRuntimeReadyResult::NotReady;
    };
    let Ok(plugin_pkg) = serde_json::from_str::<serde_json::Value>(&plugin_raw) else {
        return BundledRuntimeReadyResult::NotReady;
    };
    if vite_pkg.get("version").and_then(serde_json::Value::as_str) != Some(spec.vite_version.as_str())
        || plugin_pkg.get("version").and_then(serde_json::Value::as_str) != Some(spec.plugin_react_version.as_str())
    {
        return BundledRuntimeReadyResult::NotReady;
    }

    let Some(vite_pkg_parent) = vite_pkg_path.parent() else {
        return BundledRuntimeReadyResult::NotReady;
    };
    let Some(plugin_pkg_parent) = plugin_pkg_path.parent() else {
        return BundledRuntimeReadyResult::NotReady;
    };
    let Ok(vite_pkg_dir) = std::fs::canonicalize(vite_pkg_parent) else {
        return BundledRuntimeReadyResult::NotReady;
    };
    let Ok(plugin_pkg_dir) = std::fs::canonicalize(plugin_pkg_parent) else {
        return BundledRuntimeReadyResult::NotReady;
    };
    let Some(vite_entry) =
        resolve_package_entry(&vite_pkg_dir, &vite_pkg, &["dist/node/index.js", "dist/node/index.cjs"])
    else {
        return BundledRuntimeReadyResult::NotReady;
    };
    let Some(react_plugin_entry) =
        resolve_package_entry(&plugin_pkg_dir, &plugin_pkg, &["dist/index.js", "dist/index.mjs"])
    else {
        return BundledRuntimeReadyResult::NotReady;
    };

    if is_packaged {
        let Ok(runtime_real) = std::fs::canonicalize(runtime_dir) else {
            return BundledRuntimeReadyResult::NotReady;
        };
        let Ok(vite_real) = std::fs::canonicalize(&vite_entry) else {
            return BundledRuntimeReadyResult::NotReady;
        };
        let Ok(plugin_real) = std::fs::canonicalize(&react_plugin_entry) else {
            return BundledRuntimeReadyResult::NotReady;
        };
        if !is_path_inside(&runtime_real, &vite_real) || !is_path_inside(&runtime_real, &plugin_real) {
            return BundledRuntimeReadyResult::NotReady;
        }
    }

    BundledRuntimeReadyResult::Ready(BundledRuntimeReadyInfo { vite_entry, react_plugin_entry, node_modules_dir })
}

/// Returns true when PID is dead (`ESRCH`), false if running or `EPERM`.
pub fn is_pid_dead(pid: u32) -> bool {
    let Ok(raw) = i32::try_from(pid) else {
        return true;
    };
    let Some(p) = rustix::process::Pid::from_raw(raw) else {
        return true;
    };
    match rustix::process::test_kill_process(p) {
        Ok(()) => false,
        Err(rustix::io::Errno::PERM) => false,
        Err(_) => true,
    }
}

fn kill_process_group(pid: u32, signal: rustix::process::Signal) {
    let Ok(raw) = i32::try_from(pid) else {
        return;
    };
    let Some(p) = rustix::process::Pid::from_raw(raw) else {
        return;
    };
    if rustix::process::kill_process_group(p, signal).is_err() {
        let _ignored = rustix::process::kill_process(p, signal);
    }
}

fn is_hex_n(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_uuid_like(s: &str) -> bool {
    s.len() == 36 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f' | b'-'))
}

fn parse_runtime_dir_hash(name: &str) -> Option<&str> {
    if let Some(hash) = name.strip_suffix("-e2e") {
        is_hex_n(hash, 16).then_some(hash)
    } else {
        is_hex_n(name, 16).then_some(name)
    }
}

fn parse_tmp_attempt_pid(name: &str) -> Option<u32> {
    let rest = name.strip_prefix(".tmp-")?;
    let hash = rest.get(..16)?;
    if !is_hex_n(hash, 16) || rest.as_bytes().get(16).copied() != Some(b'-') {
        return None;
    }
    let after_hash = rest.get(17..)?;
    let dash = after_hash.find('-')?;
    let pid_str = after_hash.get(..dash)?;
    let uuid_str = after_hash.get(dash + 1..)?;
    if pid_str.is_empty() || !pid_str.bytes().all(|b| b.is_ascii_digit()) || !is_uuid_like(uuid_str) {
        return None;
    }
    pid_str.parse::<u32>().ok()
}

fn is_tmp_stale_or_prune(name: &str) -> bool {
    if let Some(rest) = name.strip_prefix(".tmp-stale-") {
        return is_uuid_like(rest);
    }
    if let Some(rest) = name.strip_prefix(".tmp-prune-") {
        return is_uuid_like(rest);
    }
    false
}

fn mtime_ms(meta: &std::fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// Input options for [`prune_bundled_board_runtimes`].
pub struct PruneBundledRuntimesInput<'a> {
    /// `<userData>` directory.
    pub user_data_dir: &'a Path,
    /// Directory name to keep (e.g. `<lockHash>` or `<lockHash>-e2e`).
    pub keep_dir_name: &'a str,
    /// Callback returning currently in-use runtime hashes evaluated at prune time.
    pub get_in_use_hashes: Option<&'a (dyn Fn() -> HashSet<String> + Send + Sync)>,
    /// Optional injectable clock (epoch ms).
    pub now: Option<&'a (dyn Fn() -> u64 + Send + Sync)>,
    /// Optional stale `.tmp-*` age threshold in ms.
    pub stale_tmp_age_ms: Option<u64>,
    /// Optional injectable PID liveness checker.
    pub is_pid_dead_fn: Option<&'a (dyn Fn(u32) -> bool + Send + Sync)>,
}

/// Best-effort safe no-follow post-stamp pruner (`M5`, `OQ2`, `n-r2-2`, `n-r2-4`).
pub fn prune_bundled_board_runtimes(input: PruneBundledRuntimesInput<'_>) {
    let now_val = input.now.map(|f| f()).unwrap_or_else(epoch_ms);
    let stale_age_ms = input.stale_tmp_age_ms.unwrap_or(BUNDLED_RUNTIME_STALE_TMP_AGE_MS);
    let runtime_root = bundled_runtime_root(input.user_data_dir);

    let Ok(root_stat) = std::fs::symlink_metadata(&runtime_root) else {
        return;
    };
    if !root_stat.is_dir() || root_stat.file_type().is_symlink() {
        return;
    }

    let Ok(read_dir) = std::fs::read_dir(&runtime_root) else {
        return;
    };

    let in_use_hashes = input.get_in_use_hashes.map(|f| f()).unwrap_or_default();

    for entry in read_dir.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if name == input.keep_dir_name {
            continue;
        }
        let entry_path = runtime_root.join(&name);
        let Ok(entry_stat) = std::fs::symlink_metadata(&entry_path) else {
            continue;
        };
        if entry_stat.file_type().is_symlink() || !entry_stat.is_dir() {
            continue;
        }

        if let Some(hash) = parse_runtime_dir_hash(&name) {
            if in_use_hashes.contains(hash) {
                continue;
            }
            let prune_target = runtime_root.join(format!(".tmp-prune-{}", uuid::Uuid::new_v4()));
            if std::fs::rename(&entry_path, &prune_target).is_ok() {
                drop(std::fs::remove_dir_all(&prune_target));
            }
            continue;
        }

        if let Some(pid) = parse_tmp_attempt_pid(&name) {
            let dead = input.is_pid_dead_fn.map(|f| f(pid)).unwrap_or_else(|| is_pid_dead(pid));
            if now_val.saturating_sub(mtime_ms(&entry_stat)) > stale_age_ms && dead {
                drop(std::fs::remove_dir_all(&entry_path));
            }
            continue;
        }

        if is_tmp_stale_or_prune(&name) && now_val.saturating_sub(mtime_ms(&entry_stat)) > stale_age_ms {
            drop(std::fs::remove_dir_all(&entry_path));
        }
    }
}

/// Spawns `npm ci --ignore-scripts --no-audit --no-fund` in its own detached process group,
/// killing the full process group on abort or timeout, and returning bounded output tail on error.
pub async fn default_run_bundled_npm_ci(input: BundledNpmRunInput) -> BundledNpmRunResult {
    if input.signal.is_cancelled() {
        return BundledNpmRunResult::Interrupted;
    }

    let mut cmd = tokio::process::Command::new(&input.npm);
    cmd.args(["ci", "--ignore-scripts", "--no-audit", "--no-fund"])
        .current_dir(&input.cwd)
        .env_clear()
        .envs(&input.env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);

    let mut child = match aiden_core::spawn_lock::with_spawn_lock(|| cmd.spawn()) {
        Ok(c) => c,
        Err(err) => {
            if input.signal.is_cancelled() {
                return BundledNpmRunResult::Interrupted;
            }
            return BundledNpmRunResult::InstallFailed {
                exit_code: None,
                tail: last_lines(&err.to_string(), TAIL_LINES, TAIL_CHARS),
            };
        }
    };

    let child_pid = child.id().unwrap_or(0);
    let output_buf: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));

    let spawn_reader = |mut reader: Box<dyn tokio::io::AsyncRead + Unpin + Send>, buf: Arc<Mutex<Vec<u8>>>| {
        tokio::spawn(async move {
            let mut chunk = [0u8; 4096];
            while let Ok(n) = reader.read(&mut chunk).await {
                if n == 0 {
                    break;
                }
                if let Ok(mut guard) = buf.lock() {
                    guard.extend_from_slice(&chunk[..n]);
                    if guard.len() > 64 * 1024 {
                        let keep_from = guard.len() - 32 * 1024;
                        guard.drain(..keep_from);
                    }
                }
            }
        })
    };

    let stdout_task = child.stdout.take().map(|s| spawn_reader(Box::new(s), Arc::clone(&output_buf)));
    let stderr_task = child.stderr.take().map(|s| spawn_reader(Box::new(s), Arc::clone(&output_buf)));

    let terminate_group = |pid: u32| {
        kill_process_group(pid, rustix::process::Signal::TERM);
        // Keep the delayed SIGKILL timer alive even if the group leader exits early so
        // grandchildren that ignore SIGTERM are still terminated.
        if pid > 0 {
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(KILL_GRACE_MS)).await;
                kill_process_group(pid, rustix::process::Signal::KILL);
            });
        }
    };

    let drain_bounded = |task: Option<tokio::task::JoinHandle<()>>| async move {
        if let Some(handle) = task {
            let abort_handle = handle.abort_handle();
            if tokio::time::timeout(Duration::from_millis(PIPE_DRAIN_TIMEOUT_MS), handle).await.is_err() {
                abort_handle.abort();
            }
        }
    };

    let sleep = tokio::time::sleep(Duration::from_millis(input.timeout_ms));
    tokio::pin!(sleep);

    let outcome = tokio::select! {
        status = child.wait() => {
            if input.signal.is_cancelled() {
                if let Some(t) = stdout_task {
                    t.abort();
                }
                if let Some(t) = stderr_task {
                    t.abort();
                }
                BundledNpmRunResult::Interrupted
            } else {
                match status {
                    Ok(st) if st.success() => {
                        if let Some(t) = stdout_task {
                            t.abort();
                        }
                        if let Some(t) = stderr_task {
                            t.abort();
                        }
                        BundledNpmRunResult::Ok
                    }
                    Ok(st) => {
                        tokio::join!(drain_bounded(stdout_task), drain_bounded(stderr_task));
                        let raw = output_buf.lock().map(|g| String::from_utf8_lossy(&g).into_owned()).unwrap_or_default();
                        BundledNpmRunResult::InstallFailed {
                            exit_code: st.code(),
                            tail: last_lines(&raw, TAIL_LINES, TAIL_CHARS),
                        }
                    }
                    Err(err) => {
                        if let Some(t) = stdout_task {
                            t.abort();
                        }
                        if let Some(t) = stderr_task {
                            t.abort();
                        }
                        BundledNpmRunResult::InstallFailed {
                            exit_code: None,
                            tail: last_lines(&err.to_string(), TAIL_LINES, TAIL_CHARS),
                        }
                    }
                }
            }
        }
        () = input.signal.cancelled() => {
            terminate_group(child_pid);
            drop(tokio::time::timeout(Duration::from_millis(KILL_GRACE_MS + 1_000), child.wait()).await);
            if let Some(t) = stdout_task {
                t.abort();
            }
            if let Some(t) = stderr_task {
                t.abort();
            }
            BundledNpmRunResult::Interrupted
        }
        () = &mut sleep => {
            terminate_group(child_pid);
            drop(tokio::time::timeout(Duration::from_millis(KILL_GRACE_MS + 1_000), child.wait()).await);
            if let Some(t) = stdout_task {
                t.abort();
            }
            if let Some(t) = stderr_task {
                t.abort();
            }
            BundledNpmRunResult::InstallTimeout
        }
    };

    outcome
}

struct SharedInstall {
    controller: CancellationToken,
    waiters: Mutex<usize>,
    result_rx: watch::Receiver<Option<BundledRuntimeInstallResult>>,
}

static IN_FLIGHT_INSTALLS: LazyLock<Mutex<HashMap<String, Arc<SharedInstall>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Aborts every in-flight bundled runtime install (`M4`).
pub fn cancel_all_runtime_installs() {
    let active: Vec<Arc<SharedInstall>> = {
        let Ok(mut guard) = IN_FLIGHT_INSTALLS.lock() else {
            return;
        };
        guard.drain().map(|(_, v)| v).collect()
    };
    for shared in active {
        shared.controller.cancel();
    }
}

/// Input options for [`install_bundled_board_runtime`].
pub struct InstallBundledBoardRuntimeInput {
    /// `<userData>` directory.
    pub user_data_dir: PathBuf,
    /// Validated bundled runner spec.
    pub spec: BundledRunnerSpec,
    /// Whether running in a packaged build.
    pub is_packaged: bool,
    /// Path to `npm` executable (required unless `e2e_node_modules` is set unpackaged).
    pub npm: Option<PathBuf>,
    /// Scrubbed environment for `npm ci`.
    pub env: BTreeMap<String, String>,
    /// Optional E2E `node_modules` symlink source (ignored when `is_packaged`).
    pub e2e_node_modules: Option<PathBuf>,
    /// Per-waiter cancellation token.
    pub signal: Option<CancellationToken>,
    /// Callback returning currently in-use runtime hashes evaluated at prune time.
    pub get_in_use_hashes: Option<Arc<dyn Fn() -> HashSet<String> + Send + Sync>>,
    /// Injectable clock (epoch ms).
    pub now: Option<Arc<dyn Fn() -> u64 + Send + Sync>>,
    /// Install timeout in ms (defaults to 5 minutes).
    pub timeout_ms: Option<u64>,
    /// Stale temp age in ms (defaults to 1 hour).
    pub stale_tmp_age_ms: Option<u64>,
    /// Injectable `npm ci` runner.
    pub run_npm_ci: Option<BundledNpmRunner>,
    /// Test hook: await post-stamp pruning before resolving.
    pub await_prune_for_test: bool,
    /// Test hook: invoked deterministically after shared install settles and tempDir cleanup finishes.
    pub on_settled_for_test: Option<Arc<dyn Fn() + Send + Sync>>,
}

fn is_rename_collision_error(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::AlreadyExists
            | std::io::ErrorKind::DirectoryNotEmpty
            | std::io::ErrorKind::PermissionDenied
            | std::io::ErrorKind::IsADirectory
    )
}

async fn run_shared_install(
    input: InstallBundledBoardRuntimeInput,
    dir_name: String,
    effective_e2e: Option<PathBuf>,
    controller: CancellationToken,
) -> BundledRuntimeInstallResult {
    let now_fn = input.now.unwrap_or_else(|| Arc::new(epoch_ms));
    let timeout_ms = input.timeout_ms.unwrap_or(BUNDLED_RUNTIME_INSTALL_TIMEOUT_MS);
    let runtime_root = bundled_runtime_root(&input.user_data_dir);
    let final_dir = runtime_root.join(&dir_name);

    // Step 1 (M5): refuse symlinked or non-directory runtime_root.
    match std::fs::symlink_metadata(&runtime_root) {
        Ok(root_stat) => {
            if !root_stat.is_dir() || root_stat.file_type().is_symlink() {
                return BundledRuntimeInstallResult::Err(DesignAppProblem::InstallFailed {
                    exit_code: None,
                    tail: "Runtime folder is not a regular directory.".to_owned(),
                });
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            return BundledRuntimeInstallResult::Err(DesignAppProblem::InstallFailed {
                exit_code: None,
                tail: last_lines(&err.to_string(), TAIL_LINES, TAIL_CHARS),
            });
        }
    }

    // Step 2: fast-path if already stamped & valid.
    if let BundledRuntimeReadyResult::Ready(existing) =
        is_bundled_runtime_ready(&final_dir, &input.spec, input.is_packaged)
    {
        return BundledRuntimeInstallResult::Ok {
            runtime_dir: final_dir,
            vite_entry: existing.vite_entry,
            react_plugin_entry: existing.react_plugin_entry,
            node_modules_dir: existing.node_modules_dir,
        };
    }

    if controller.is_cancelled() {
        return BundledRuntimeInstallResult::Err(DesignAppProblem::Interrupted);
    }

    if let Err(err) = std::fs::create_dir_all(&runtime_root) {
        return BundledRuntimeInstallResult::Err(DesignAppProblem::InstallFailed {
            exit_code: None,
            tail: last_lines(&err.to_string(), TAIL_LINES, TAIL_CHARS),
        });
    }
    drop(std::fs::set_permissions(&runtime_root, std::fs::Permissions::from_mode(0o700)));

    let temp_dir =
        runtime_root.join(format!(".tmp-{}-{}-{}", input.spec.lock_hash, std::process::id(), uuid::Uuid::new_v4()));
    if let Err(err) = std::fs::create_dir_all(&temp_dir) {
        return BundledRuntimeInstallResult::Err(DesignAppProblem::InstallFailed {
            exit_code: None,
            tail: last_lines(&err.to_string(), TAIL_LINES, TAIL_CHARS),
        });
    }
    drop(std::fs::set_permissions(&temp_dir, std::fs::Permissions::from_mode(0o700)));

    let result = 'install: {
        // Step 4: materialize manifest, lockfile, and .npmrc inside temp_dir.
        for (fname, content) in [
            ("package.json", &input.spec.files.package_json),
            ("package-lock.json", &input.spec.files.package_lock_json),
            (".npmrc", &input.spec.files.npmrc),
        ] {
            let fpath = temp_dir.join(fname);
            if let Err(err) = std::fs::write(&fpath, content) {
                break 'install BundledRuntimeInstallResult::Err(DesignAppProblem::InstallFailed {
                    exit_code: None,
                    tail: last_lines(&err.to_string(), TAIL_LINES, TAIL_CHARS),
                });
            }
            drop(std::fs::set_permissions(&fpath, std::fs::Permissions::from_mode(0o600)));
        }

        let stamp_source = if let Some(ref e2e_nm) = effective_e2e {
            if let Err(err) = symlink(e2e_nm, temp_dir.join("node_modules")) {
                break 'install BundledRuntimeInstallResult::Err(DesignAppProblem::InstallFailed {
                    exit_code: None,
                    tail: last_lines(&err.to_string(), TAIL_LINES, TAIL_CHARS),
                });
            }
            "e2e"
        } else {
            let Some(npm_path) = input.npm else {
                break 'install BundledRuntimeInstallResult::Err(DesignAppProblem::ManagerMissing {
                    manager: PackageManagerName::Npm,
                });
            };
            let run_input = BundledNpmRunInput {
                npm: npm_path,
                cwd: temp_dir.clone(),
                env: input.env,
                signal: controller.clone(),
                timeout_ms,
            };
            let run_res = match input.run_npm_ci {
                Some(ref runner) => runner(run_input).await,
                None => default_run_bundled_npm_ci(run_input).await,
            };
            match run_res {
                BundledNpmRunResult::Ok => "npm",
                BundledNpmRunResult::Interrupted => {
                    break 'install BundledRuntimeInstallResult::Err(DesignAppProblem::Interrupted);
                }
                BundledNpmRunResult::InstallTimeout => {
                    break 'install BundledRuntimeInstallResult::Err(DesignAppProblem::InstallTimeout);
                }
                BundledNpmRunResult::InstallFailed { exit_code, tail } => {
                    break 'install BundledRuntimeInstallResult::Err(DesignAppProblem::InstallFailed {
                        exit_code,
                        tail,
                    });
                }
            }
        };

        if controller.is_cancelled() {
            break 'install BundledRuntimeInstallResult::Err(DesignAppProblem::Interrupted);
        }

        // Step 6: atomic rename temp_dir -> final_dir with race/stale-dir handling (M5).
        let mut reused_existing = false;
        if let Err(rename_err) = std::fs::rename(&temp_dir, &final_dir) {
            if is_rename_collision_error(&rename_err) {
                if matches!(
                    is_bundled_runtime_ready(&final_dir, &input.spec, input.is_packaged),
                    BundledRuntimeReadyResult::Ready(_)
                ) {
                    reused_existing = true;
                } else {
                    let stale_eligible = std::fs::symlink_metadata(&final_dir)
                        .ok()
                        .filter(|s| s.is_dir() && !s.file_type().is_symlink())
                        .is_some_and(|s| now_fn().saturating_sub(mtime_ms(&s)) > timeout_ms);
                    if stale_eligible {
                        let stale_aside = runtime_root.join(format!(".tmp-stale-{}", uuid::Uuid::new_v4()));
                        if std::fs::rename(&final_dir, &stale_aside).is_err()
                            || std::fs::rename(&temp_dir, &final_dir).is_err()
                        {
                            break 'install BundledRuntimeInstallResult::Err(DesignAppProblem::InstallFailed {
                                exit_code: None,
                                tail: "Runtime folder already exists and could not be replaced.".to_owned(),
                            });
                        }
                        drop(std::fs::remove_dir_all(&stale_aside));
                    } else {
                        break 'install BundledRuntimeInstallResult::Err(DesignAppProblem::InstallFailed {
                            exit_code: None,
                            tail: "Runtime folder already exists and is not ready.".to_owned(),
                        });
                    }
                }
            } else {
                break 'install BundledRuntimeInstallResult::Err(DesignAppProblem::InstallFailed {
                    exit_code: None,
                    tail: last_lines(&rename_err.to_string(), TAIL_LINES, TAIL_CHARS),
                });
            }
        }

        // Step 7 (S8): write completion stamp strictly AFTER rename succeeds.
        if !reused_existing {
            let stamp_val = serde_json::json!({
                "version": 1,
                "lockHash": input.spec.lock_hash,
                "source": stamp_source,
                "viteVersion": input.spec.vite_version,
                "pluginReactVersion": input.spec.plugin_react_version,
                "installedAt": now_fn(),
            });
            let stamp_json_str = serde_json::to_string(&stamp_val).unwrap_or_default();
            let parsed = aiden_json::parse(&stamp_json_str);
            let write_res = parsed.map_err(|e| e.to_string()).and_then(|v| {
                write_json_atomic(
                    &final_dir.join(STAMP_FILE),
                    &v,
                    WriteJson {
                        space: Some(2),
                        trailing_newline: true,
                        write: WriteAtomic { mode: Some(0o600), ..WriteAtomic::default() },
                    },
                )
                .map_err(|e| e.to_string())
            });
            if let Err(err) = write_res {
                break 'install BundledRuntimeInstallResult::Err(DesignAppProblem::InstallFailed {
                    exit_code: None,
                    tail: last_lines(&err, TAIL_LINES, TAIL_CHARS),
                });
            }
        }

        // Step 8: re-verify installed runtime before returning ready.
        let BundledRuntimeReadyResult::Ready(verified) =
            is_bundled_runtime_ready(&final_dir, &input.spec, input.is_packaged)
        else {
            break 'install BundledRuntimeInstallResult::Err(DesignAppProblem::InstallFailed {
                exit_code: None,
                tail: "Installed component board runtime failed verification.".to_owned(),
            });
        };

        // Step 10 (M5, OQ2, m-r2-3): detached non-blocking post-stamp prune.
        let prune_user_data = input.user_data_dir.clone();
        let prune_keep = dir_name.clone();
        let prune_in_use = input.get_in_use_hashes.clone();
        let prune_now = Arc::clone(&now_fn);
        let prune_stale_age = input.stale_tmp_age_ms;
        let prune_task = tokio::task::spawn_blocking(move || {
            let in_use_ref = prune_in_use.as_deref();
            let now_ref: &(dyn Fn() -> u64 + Send + Sync) = prune_now.as_ref();
            prune_bundled_board_runtimes(PruneBundledRuntimesInput {
                user_data_dir: &prune_user_data,
                keep_dir_name: &prune_keep,
                get_in_use_hashes: in_use_ref,
                now: Some(now_ref),
                stale_tmp_age_ms: prune_stale_age,
                is_pid_dead_fn: None,
            });
        });
        if input.await_prune_for_test {
            drop(prune_task.await);
        }

        BundledRuntimeInstallResult::Ok {
            runtime_dir: final_dir,
            vite_entry: verified.vite_entry,
            react_plugin_entry: verified.react_plugin_entry,
            node_modules_dir: verified.node_modules_dir,
        }
    };

    // Step 9: always clean up temp_dir if it was not renamed into final_dir.
    if temp_dir.exists() {
        drop(std::fs::remove_dir_all(&temp_dir));
    }

    result
}

/// Installs `<userData>/design-board-runtime/<lockHash>/` (or `<lockHash>-e2e`
/// in unpackaged E2E runs) with waiter-isolated ref-counted cancellation,
/// atomic rename, post-rename S8 stamp, and safe detached post-stamp pruning.
pub async fn install_bundled_board_runtime(input: InstallBundledBoardRuntimeInput) -> BundledRuntimeInstallResult {
    if input.signal.as_ref().is_some_and(CancellationToken::is_cancelled) {
        return BundledRuntimeInstallResult::Err(DesignAppProblem::Interrupted);
    }

    let effective_e2e = if !input.is_packaged { input.e2e_node_modules.clone() } else { None };
    let dir_name =
        if effective_e2e.is_some() { format!("{}-e2e", input.spec.lock_hash) } else { input.spec.lock_hash.clone() };
    let resolved_ud = if input.user_data_dir.is_absolute() {
        normalize_lexical(&input.user_data_dir)
    } else {
        std::env::current_dir()
            .map(|cwd| normalize_lexical(&cwd.join(&input.user_data_dir)))
            .unwrap_or_else(|_| normalize_lexical(&input.user_data_dir))
    };
    let key = format!("{}\0{dir_name}", resolved_ud.to_string_lossy());
    let waiter_signal = input.signal.clone();

    let shared = {
        let Ok(mut map) = IN_FLIGHT_INSTALLS.lock() else {
            return BundledRuntimeInstallResult::Err(DesignAppProblem::Interrupted);
        };
        if let Some(existing) = map.get(&key) {
            if let Ok(mut w) = existing.waiters.lock() {
                *w += 1;
            }
            Arc::clone(existing)
        } else {
            let controller = CancellationToken::new();
            let (tx, rx) = watch::channel(None);
            let entry =
                Arc::new(SharedInstall { controller: controller.clone(), waiters: Mutex::new(1), result_rx: rx });
            map.insert(key.clone(), Arc::clone(&entry));

            let key_bg = key.clone();
            let entry_bg = Arc::clone(&entry);
            let on_settled = input.on_settled_for_test.clone();
            tokio::spawn(async move {
                let res = run_shared_install(input, dir_name, effective_e2e, controller).await;
                if let Ok(mut guard) = IN_FLIGHT_INSTALLS.lock()
                    && guard.get(&key_bg).is_some_and(|e| Arc::ptr_eq(e, &entry_bg))
                {
                    guard.remove(&key_bg);
                }
                let _ignored = tx.send(Some(res));
                if let Some(cb) = on_settled {
                    cb();
                }
            });
            entry
        }
    };

    let mut rx = shared.result_rx.clone();
    let result = async {
        loop {
            if let Some(res) = rx.borrow().clone() {
                return res;
            }
            if let Some(ref sig) = waiter_signal {
                tokio::select! {
                    changed = rx.changed() => {
                        if changed.is_err() {
                            return BundledRuntimeInstallResult::Err(DesignAppProblem::Interrupted);
                        }
                    }
                    () = sig.cancelled() => {
                        return BundledRuntimeInstallResult::Err(DesignAppProblem::Interrupted);
                    }
                }
            } else if rx.changed().await.is_err() {
                return BundledRuntimeInstallResult::Err(DesignAppProblem::Interrupted);
            }
        }
    }
    .await;

    let last_waiter_left = shared
        .waiters
        .lock()
        .map(|mut w| {
            *w = w.saturating_sub(1);
            *w == 0
        })
        .unwrap_or(false);

    if last_waiter_left {
        if let Ok(mut map) = IN_FLIGHT_INSTALLS.lock()
            && map.get(&key).is_some_and(|e| Arc::ptr_eq(e, &shared))
        {
            map.remove(&key);
        }
        shared.controller.cancel();
    }

    result
}
