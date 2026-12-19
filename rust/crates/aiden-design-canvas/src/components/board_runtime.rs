//! Board runtime eligibility, workspace-confined package resolution, Vite 5-8 &
//! React >= 18 validation, Next.js bundled-vite eligibility, Node-only `engines.node`
//! check, and unpacked runner path resolution (`main/services/design-canvas/components/board-runtime.ts`).

use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use aiden_core::spawn_lock;
use aiden_design_core::design_app::{DesignAppProblem, PackageManagerName};

use crate::app_server_b::toolchain::{
    DesignNodeResolution as ToolchainNodeResolution, DesignToolchainRuntime, clear_app_toolchain_cache,
    default_app_toolchain_deps, parse_node_version_output, resolve_design_node as toolchain_resolve_design_node,
    resolve_executable,
};

use super::board_runner::materialize_board_runner_script;
use super::board_runtime_install::{
    BundledRunnerSpec, BundledRuntimeReadyInfo, BundledRuntimeReadyResult, bundled_runtime_dir, bundled_runtime_root,
    design_board_runner_dir, e2e_design_board_node_modules, is_bundled_runtime_ready, read_bundled_runner_spec,
};
pub use super::common::{BoardAppSupport, resolve_board_app_support};
use super::common::{DetectedBoardApp, is_path_inside, resolve_path};

const NODE_VERSION_TIMEOUT: Duration = Duration::from_secs(5);
const NODE_VERSION_MAX_BYTES: u64 = 4096;

static BOARD_NODE_VERSION_CACHE: LazyLock<Mutex<HashMap<String, String>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Minimum supported Vite major version for component boards.
pub const SUPPORTED_BOARD_VITE_MIN_MAJOR: u32 = 5;
/// Maximum supported Vite major version for component boards.
pub const SUPPORTED_BOARD_VITE_MAX_MAJOR: u32 = 8;
/// Minimum supported React major version for component boards.
pub const SUPPORTED_BOARD_REACT_MIN_MAJOR: u32 = 18;

/// Backwards-compatible wrapper result for `is_vite_family_app`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViteFamilySupport {
    /// Vite-family React app with `vite.config.*` (or mock app).
    Ok,
    /// Non-React app.
    NotReact,
    /// Not a supported Vite-family app.
    NotSupported,
}

/// Backwards-compatible wrapper for Vite-family eligibility (`isViteFamilyApp`).
pub fn is_vite_family_app(workspace_root: &Path, app: &DetectedBoardApp) -> ViteFamilySupport {
    match resolve_board_app_support(workspace_root, app) {
        BoardAppSupport::AppVite => ViteFamilySupport::Ok,
        BoardAppSupport::NotReact => ViteFamilySupport::NotReact,
        BoardAppSupport::BundledVite | BoardAppSupport::NotSupported => ViteFamilySupport::NotSupported,
    }
}

/// Node.js resolution outcome (`DesignNodeResolution`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesignNodeResolution {
    /// Standalone Node >= 22 found.
    Ok {
        /// Path to `node` executable.
        node: PathBuf,
        /// Exact semver version (`major.minor.patch`).
        version: String,
    },
    /// Node >= 22 missing.
    NodeMissing,
}

/// Resolved board runtime ready to start (or ready to install for `bundled-vite`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(clippy::large_enum_variant, reason = "transient board runtime resolution result")]
pub enum BoardRuntimeReady {
    /// App-owned Vite runtime.
    AppVite {
        /// Standalone `node` binary path.
        node: PathBuf,
        /// Node semver version string.
        node_version: String,
        /// Resolved `vite` Node entrypoint path.
        vite_entry: PathBuf,
        /// Vite major version (5..=8).
        vite_major: u32,
        /// React major version (>= 18).
        react_major: u32,
    },
    /// Bundled Vite runtime for Next.js.
    BundledVite {
        /// Standalone `node` binary path.
        node: PathBuf,
        /// Node semver version string.
        node_version: String,
        /// Resolved `npm` binary path (when install is needed without E2E override).
        npm: Option<PathBuf>,
        /// Vite major version from bundled spec.
        vite_major: u32,
        /// React major version (>= 18).
        react_major: u32,
        /// Validated bundled runner spec.
        spec: BundledRunnerSpec,
        /// Target runtime directory under `<userData>/design-board-runtime/`.
        runtime_dir: PathBuf,
        /// Optional unpackaged E2E `node_modules` override.
        e2e_node_modules: Option<PathBuf>,
        /// Populated when the bundled runtime is already stamped and valid.
        ready_runtime: Option<BundledRuntimeReadyInfo>,
        /// True when the bundled runtime must be installed before launch.
        needs_install: bool,
    },
}

/// Result of [`resolve_board_runtime`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(clippy::large_enum_variant, reason = "transient board runtime resolution result")]
pub enum BoardRuntimeResult {
    /// Eligible and resolved.
    Ok(BoardRuntimeReady),
    /// Refused with a structured problem.
    Err(DesignAppProblem),
}

/// Runtime environment descriptors for [`BoardRuntimeDeps`].
#[derive(Debug, Clone)]
pub struct BoardRuntimeEnv {
    /// True in packaged builds (disables E2E env hooks and enforces non-symlinked bundled runtime).
    pub is_packaged: bool,
    /// Process environment map.
    pub env: BTreeMap<String, String>,
    /// Optional packaged resources path.
    pub resources_path: Option<PathBuf>,
    /// Optional unpackaged app path.
    pub app_path: Option<PathBuf>,
}

impl Default for BoardRuntimeEnv {
    fn default() -> Self {
        Self {
            is_packaged: false,
            env: aiden_core::EnvSnapshot::capture_all().iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect(),
            resources_path: None,
            app_path: std::env::current_dir().ok(),
        }
    }
}

/// Callback type for resolving standalone Node.js.
pub type ResolveNodeFn = Arc<dyn Fn() -> DesignNodeResolution + Send + Sync>;
/// Callback type for resolving `npm` paired with a Node.js binary.
pub type ResolveNpmFn = Arc<dyn Fn(&Path) -> Option<PathBuf> + Send + Sync>;

/// Injectable dependencies for [`resolve_board_runtime`].
#[derive(Default)]
pub struct BoardRuntimeDeps {
    /// Runtime environment (`is_packaged`, `env`, paths).
    pub runtime: Option<BoardRuntimeEnv>,
    /// `<userData>` directory (required for `bundled-vite`).
    pub user_data_dir: Option<PathBuf>,
    /// Explicit `resources/design-board-runner` directory override.
    pub runner_dir: Option<PathBuf>,
    /// Custom Node resolver.
    pub resolve_node: Option<ResolveNodeFn>,
    /// Custom npm resolver.
    pub resolve_npm: Option<ResolveNpmFn>,
}

/// Parse leading `v?X.Y.Z` semver triple.
pub fn parse_semver(version: &str) -> Option<(u32, u32, u32)> {
    let trimmed = version.trim();
    let rest = trimmed.strip_prefix('v').unwrap_or(trimmed);
    let mut nums = [0u32; 3];
    let mut cursor = rest;
    for (idx, slot) in nums.iter_mut().enumerate() {
        let digits_len = cursor.bytes().take_while(u8::is_ascii_digit).count();
        if digits_len == 0 {
            return None;
        }
        *slot = cursor[..digits_len].parse::<u32>().ok()?;
        cursor = &cursor[digits_len..];
        if idx < 2 {
            cursor = cursor.strip_prefix('.')?;
        }
    }
    Some((nums[0], nums[1], nums[2]))
}

fn parse_partial_semver(text: &str) -> Option<(u32, u32, u32)> {
    let parts: Vec<&str> = text.split('.').collect();
    if parts.is_empty() || parts.len() > 3 {
        return None;
    }
    if parts.iter().any(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    let maj = parts[0].parse::<u32>().ok()?;
    let min = parts.get(1).and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
    let pat = parts.get(2).and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
    Some((maj, min, pat))
}

fn satisfies_clause(ver: (u32, u32, u32), clause: &str) -> bool {
    let parts: Vec<&str> = clause.split_whitespace().collect();
    if parts.is_empty() {
        return true;
    }
    for part in parts {
        if let Some(rest) = part.strip_prefix('^')
            && let Some((maj, min, pat)) = parse_partial_semver(rest)
        {
            if ver.0 != maj || ver < (maj, min, pat) {
                return false;
            }
            continue;
        }
        if let Some(rest) = part.strip_prefix(">=")
            && let Some(target) = parse_partial_semver(rest)
        {
            if ver < target {
                return false;
            }
            continue;
        }
        if let Some(rest) = part.strip_prefix('>')
            && let Some(target) = parse_partial_semver(rest)
        {
            if ver <= target {
                return false;
            }
            continue;
        }
        let exact_str = part.strip_prefix('=').unwrap_or(part);
        if exact_str.split('.').count() == 3
            && let Some(target) = parse_partial_semver(exact_str)
            && ver != target
        {
            return false;
        }
    }
    true
}

/// Evaluates Vite's `engines.node` range (OR-separated clauses like `^20.19.0 || >=22.12.0`).
pub fn check_node_satisfies_vite_engines(node_version: &str, engines_node: Option<&str>) -> bool {
    let Some(range) = engines_node.map(str::trim).filter(|s| !s.is_empty()) else {
        return true;
    };
    let Some(parsed) = parse_semver(node_version) else {
        return false;
    };
    let alternatives: Vec<&str> = range.split("||").map(str::trim).filter(|s| !s.is_empty()).collect();
    if alternatives.is_empty() {
        return true;
    }
    alternatives.iter().any(|clause| satisfies_clause(parsed, clause))
}

fn find_package_in_walk(
    start_dir: &Path,
    stop_dir: Option<&Path>,
    pkg_name: &str,
) -> Option<(PathBuf, serde_json::Value)> {
    let mut current = start_dir.to_path_buf();
    for _ in 0..64 {
        if let Some(stop) = stop_dir
            && !is_path_inside(stop, &current)
        {
            break;
        }
        let candidate = current.join("node_modules").join(pkg_name).join("package.json");
        if let Ok(raw_text) = std::fs::read_to_string(&candidate)
            && let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&raw_text)
            && let Some(parent) = candidate.parent()
            && let Ok(real_pkg_dir) = std::fs::canonicalize(parent)
        {
            return Some((real_pkg_dir, parsed));
        }
        if stop_dir.is_some_and(|stop| current == stop) {
            break;
        }
        let Some(parent) = current.parent() else {
            break;
        };
        if parent == current {
            break;
        }
        current = parent.to_path_buf();
    }
    None
}

fn resolve_vite_entry(pkg_dir: &Path, pkg_json: &serde_json::Value) -> Option<PathBuf> {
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
    if let Some(main) = pkg_json.get("main").and_then(serde_json::Value::as_str) {
        candidates.push(main.to_owned());
    }
    candidates.push("dist/node/index.js".to_owned());
    candidates.push("dist/node/index.cjs".to_owned());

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

fn is_executable_file(path: &Path) -> bool {
    std::fs::metadata(path).map(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0)).unwrap_or(false)
}

/// Reads `node -v` (e.g. `"v22.23.4"` -> `"22.23.4"`) with a 5-second timeout and bounded stdout read.
pub fn read_node_version(node_path: &Path, env: &BTreeMap<String, String>) -> Option<String> {
    let mut cmd = std::process::Command::new(node_path);
    cmd.arg("-v").env_clear().envs(env).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = spawn_lock::with_spawn_lock(|| cmd.spawn()).ok()?;
    let child_pid = child.id();
    let stdout = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let read_ok = stdout.take(NODE_VERSION_MAX_BYTES + 1).read_to_end(&mut buf).is_ok();
        let status_ok = child.wait().is_ok_and(|st| st.success());
        let _ignored = tx.send(if read_ok && status_ok { Some(buf) } else { None });
    });

    let buf = match rx.recv_timeout(NODE_VERSION_TIMEOUT) {
        Ok(Some(b)) => b,
        Ok(None) => return None,
        Err(_) => {
            if let Ok(raw) = i32::try_from(child_pid)
                && let Some(pid) = rustix::process::Pid::from_raw(raw)
            {
                let _ignored = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
            }
            return None;
        }
    };
    if buf.len() as u64 > NODE_VERSION_MAX_BYTES {
        return None;
    }
    let stdout_str = String::from_utf8_lossy(&buf);
    parse_node_version_output(&stdout_str)
}

/// Clears cached login-shell executable lookups and Node version reads.
pub fn clear_board_toolchain_cache() {
    clear_app_toolchain_cache();
    if let Ok(mut guard) = BOARD_NODE_VERSION_CACHE.lock() {
        guard.clear();
    }
}

/// Resolves standalone Node >= 22 + its exact semver version without requiring a package manager,
/// delegating to `app_server_b::toolchain` (PATH -> fallback dirs -> login shell with cache) and
/// bounded-timeout version reading.
/// Honors `AIDEN_E2E_DESIGN_NODE_MISSING=1` unpackaged; ignores it when `is_packaged` is true.
pub fn resolve_design_node(is_packaged: bool, env: &BTreeMap<String, String>) -> DesignNodeResolution {
    let env_map: HashMap<String, String> = env.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    let tc_runtime = DesignToolchainRuntime { is_packaged, env: env_map.clone() };
    let tc_deps = default_app_toolchain_deps(env_map);
    let env_ref = env;
    let read_ver = |candidate: &str| -> Option<String> {
        if let Ok(guard) = BOARD_NODE_VERSION_CACHE.lock()
            && let Some(cached) = guard.get(candidate)
        {
            return Some(cached.clone());
        }
        let version = read_node_version(Path::new(candidate), env_ref)?;
        if let Ok(mut guard) = BOARD_NODE_VERSION_CACHE.lock() {
            guard.insert(candidate.to_owned(), version.clone());
        }
        Some(version)
    };
    match toolchain_resolve_design_node(&tc_runtime, Some(&tc_deps.node), Some(&read_ver)) {
        ToolchainNodeResolution::Ok { node, version } => {
            DesignNodeResolution::Ok { node: PathBuf::from(node), version }
        }
        ToolchainNodeResolution::NodeMissing => DesignNodeResolution::NodeMissing,
    }
}

fn resolve_design_npm(node_path: &Path, env: &BTreeMap<String, String>) -> Option<PathBuf> {
    if let Some(dir) = node_path.parent() {
        let beside = dir.join("npm");
        if is_executable_file(&beside) {
            return Some(beside);
        }
    }
    let env_map: HashMap<String, String> = env.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    let tc_deps = default_app_toolchain_deps(env_map);
    resolve_executable("npm", &tc_deps.manager).map(PathBuf::from)
}

/// Validates framework eligibility, resolves `vite` & `react` (for Vite-family)
/// or `react` & `react-dom` + bundled runner spec (for Next.js) confined to
/// `workspace_real`, checks Vite 5..=8, React >= 18, and checks standalone Node
/// against Vite's `engines.node`.
pub fn resolve_board_runtime(
    workspace_root: &Path,
    app: &DetectedBoardApp,
    deps: &BoardRuntimeDeps,
) -> BoardRuntimeResult {
    let support = resolve_board_app_support(workspace_root, app);
    match support {
        BoardAppSupport::NotReact => return BoardRuntimeResult::Err(DesignAppProblem::NotReact),
        BoardAppSupport::NotSupported => {
            return BoardRuntimeResult::Err(DesignAppProblem::NotSupported { framework: app.framework });
        }
        BoardAppSupport::AppVite | BoardAppSupport::BundledVite => {}
    }

    let Ok(workspace_real) = std::fs::canonicalize(workspace_root) else {
        return BoardRuntimeResult::Err(DesignAppProblem::NoAccess);
    };
    let app_candidate = if app.root == "." {
        workspace_real.clone()
    } else {
        let mut p = workspace_real.clone();
        for seg in app.root.split('/') {
            p.push(seg);
        }
        p
    };
    let Ok(app_real) = std::fs::canonicalize(&app_candidate) else {
        return BoardRuntimeResult::Err(DesignAppProblem::NoAccess);
    };
    if !is_path_inside(&workspace_real, &app_real) {
        return BoardRuntimeResult::Err(DesignAppProblem::NoAccess);
    }

    let runtime_env = deps.runtime.clone().unwrap_or_default();

    if support == BoardAppSupport::BundledVite {
        let react_pkg = find_package_in_walk(&app_real, Some(&workspace_real), "react");
        let react_dom_pkg = find_package_in_walk(&app_real, Some(&workspace_real), "react-dom");
        let (Some((_, react_json)), Some(_)) = (react_pkg, react_dom_pkg) else {
            let above = workspace_real.parent().filter(|p| *p != workspace_real).and_then(|parent| {
                find_package_in_walk(parent, None, "react").or_else(|| find_package_in_walk(parent, None, "react-dom"))
            });
            return BoardRuntimeResult::Err(DesignAppProblem::NotInstalled {
                hint: above.map(|_| "open-repo-root".to_owned()),
            });
        };

        let react_ver_str =
            react_json.get("version").and_then(serde_json::Value::as_str).unwrap_or_default().to_owned();
        let Some((react_major, _, _)) =
            parse_semver(&react_ver_str).filter(|(maj, _, _)| *maj >= SUPPORTED_BOARD_REACT_MIN_MAJOR)
        else {
            return BoardRuntimeResult::Err(DesignAppProblem::BoardReactUnsupported {
                found: (!react_ver_str.is_empty()).then_some(react_ver_str),
            });
        };

        let runner_dir = deps.runner_dir.clone().unwrap_or_else(|| {
            let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            design_board_runner_dir(
                runtime_env.is_packaged,
                runtime_env.resources_path.as_deref().unwrap_or(&cwd),
                runtime_env.app_path.as_deref().unwrap_or(&cwd),
            )
        });
        let Ok(spec) = read_bundled_runner_spec(&runner_dir) else {
            return BoardRuntimeResult::Err(DesignAppProblem::Unavailable);
        };

        let node_res = match deps.resolve_node {
            Some(ref f) => f(),
            None => resolve_design_node(runtime_env.is_packaged, &runtime_env.env),
        };
        let DesignNodeResolution::Ok { node, version: node_version } = node_res else {
            return BoardRuntimeResult::Err(DesignAppProblem::NodeMissing);
        };
        if let Some(ref engines) = spec.engines_node
            && !check_node_satisfies_vite_engines(&node_version, Some(engines))
        {
            return BoardRuntimeResult::Err(DesignAppProblem::NodeTooOld {
                required: engines.clone(),
                found: node_version,
            });
        }

        let e2e_node_modules = e2e_design_board_node_modules(runtime_env.is_packaged, &runtime_env.env);
        let Some(ref user_data_dir) = deps.user_data_dir else {
            return BoardRuntimeResult::Err(DesignAppProblem::Unavailable);
        };
        let target_runtime_dir = bundled_runtime_dir(user_data_dir, &spec.lock_hash, e2e_node_modules.is_some());
        let ready_check = is_bundled_runtime_ready(&target_runtime_dir, &spec, runtime_env.is_packaged);
        let ready_runtime = match ready_check {
            BundledRuntimeReadyResult::Ready(info) => Some(info),
            BundledRuntimeReadyResult::NotReady => None,
        };

        let mut npm_path = None;
        if ready_runtime.is_none() && e2e_node_modules.is_none() {
            let resolved_npm = match deps.resolve_npm {
                Some(ref f) => f(&node),
                None => resolve_design_npm(&node, &runtime_env.env),
            };
            let Some(npm) = resolved_npm else {
                return BoardRuntimeResult::Err(DesignAppProblem::ManagerMissing { manager: PackageManagerName::Npm });
            };
            npm_path = Some(npm);
        }

        let vite_major = parse_semver(&spec.vite_version).map(|(m, _, _)| m).unwrap_or(8);
        let needs_install = ready_runtime.is_none();
        return BoardRuntimeResult::Ok(BoardRuntimeReady::BundledVite {
            node,
            node_version,
            npm: npm_path,
            vite_major,
            react_major,
            spec,
            runtime_dir: target_runtime_dir,
            e2e_node_modules,
            ready_runtime,
            needs_install,
        });
    }

    // 1. Confined upward walk stopping at workspace_real (M-B)
    let vite_pkg = find_package_in_walk(&app_real, Some(&workspace_real), "vite");
    let react_pkg = find_package_in_walk(&app_real, Some(&workspace_real), "react");
    let (Some((vite_dir, vite_json)), Some((_, react_json))) = (vite_pkg, react_pkg) else {
        let above = workspace_real
            .parent()
            .filter(|p| *p != workspace_real)
            .and_then(|parent| find_package_in_walk(parent, None, "vite"));
        return BoardRuntimeResult::Err(DesignAppProblem::NotInstalled {
            hint: above.map(|_| "open-repo-root".to_owned()),
        });
    };

    // 2. Vite major 5..=8
    let vite_ver_str = vite_json.get("version").and_then(serde_json::Value::as_str).unwrap_or_default().to_owned();
    let Some((vite_major, _, _)) = parse_semver(&vite_ver_str)
        .filter(|(m, _, _)| *m >= SUPPORTED_BOARD_VITE_MIN_MAJOR && *m <= SUPPORTED_BOARD_VITE_MAX_MAJOR)
    else {
        return BoardRuntimeResult::Err(DesignAppProblem::BoardViteUnsupported {
            found: (!vite_ver_str.is_empty()).then_some(vite_ver_str),
        });
    };

    // 3. React >= 18
    let react_ver_str = react_json.get("version").and_then(serde_json::Value::as_str).unwrap_or_default().to_owned();
    let Some((react_major, _, _)) =
        parse_semver(&react_ver_str).filter(|(m, _, _)| *m >= SUPPORTED_BOARD_REACT_MIN_MAJOR)
    else {
        return BoardRuntimeResult::Err(DesignAppProblem::BoardReactUnsupported {
            found: (!react_ver_str.is_empty()).then_some(react_ver_str),
        });
    };

    // 4. Node-only toolchain resolution + Vite engines.node check
    let node_res = match deps.resolve_node {
        Some(ref f) => f(),
        None => resolve_design_node(runtime_env.is_packaged, &runtime_env.env),
    };
    let DesignNodeResolution::Ok { node, version: node_version } = node_res else {
        return BoardRuntimeResult::Err(DesignAppProblem::NodeMissing);
    };
    let engines_node = vite_json.get("engines").and_then(|e| e.get("node")).and_then(serde_json::Value::as_str);
    if let Some(required) = engines_node
        && !check_node_satisfies_vite_engines(&node_version, Some(required))
    {
        return BoardRuntimeResult::Err(DesignAppProblem::NodeTooOld {
            required: required.to_owned(),
            found: node_version,
        });
    }

    let Some(vite_entry) = resolve_vite_entry(&vite_dir, &vite_json) else {
        return BoardRuntimeResult::Err(DesignAppProblem::BoardViteUnsupported {
            found: (!vite_ver_str.is_empty()).then_some(vite_ver_str),
        });
    };

    BoardRuntimeResult::Ok(BoardRuntimeReady::AppVite { node, node_version, vite_entry, vite_major, react_major })
}

/// Resolves the bundled runner path (`app.asar.unpacked` when packaged, `build/main` when unpackaged).
pub fn resolve_board_runner_path(is_packaged: bool, resources_path: &Path, app_path: &Path) -> PathBuf {
    if is_packaged {
        resources_path.join("app.asar.unpacked").join("build").join("main").join("design-board-runner.mjs")
    } else {
        app_path.join("build").join("main").join("design-board-runner.mjs")
    }
}

/// Default Rust runtime runner path: atomically materializes the embedded `design-board-runner.mjs`
/// bundle into `<userData>/design-board-runtime/` with `0600` permissions.
pub fn default_board_runner_path(user_data_dir: &Path) -> Result<PathBuf, String> {
    materialize_board_runner_script(&bundled_runtime_root(user_data_dir))
}
