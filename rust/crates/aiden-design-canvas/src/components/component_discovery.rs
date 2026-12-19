//! Confined static discovery of `*.canvas.{tsx,jsx}` files and optional
//! `.aiden/canvas/setup.{tsx,ts,jsx,js}` (`main/services/design-canvas/components/component-discovery.ts`).

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aiden_design_core::component_frame::is_component_canvas_file;
use aiden_design_core::design_app::FrameworkId;
use aiden_shared::js::locale_compare;
use aiden_tools::model_file_policy::{ProtectedPathFinalKind, is_protected_credential_path};
use serde::{Deserialize, Serialize};

use crate::app_server_a::route_fs::{RealRouteFs, RouteDirEntry, RouteFs, confined_root as route_confined_root};

use super::common::{
    BoardAppSupport, DetectedBoardApp, epoch_ms, is_path_inside, normalize_lexical, relative_path,
    resolve_board_app_support, to_posix_string,
};
use super::component_discovery_core::{
    CANVAS_SETUP_CANDIDATES, COMPONENT_DISCOVERY_SKIP_DIRS, ComponentDiscoveryLimits, ScanCanvasFileResult,
    ScannedCanvasCard, default_canvas_file_title, scan_canvas_file,
};

/// Scope where `.aiden/canvas/setup.*` was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SetupScope {
    /// Inside `<appRoot>/.aiden/canvas/setup.*`.
    App,
    /// Fallback inside `<workspaceRoot>/.aiden/canvas/setup.*`.
    Workspace,
}

/// Setup error code when workspace setup cannot be shared safely.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SetupError {
    /// Workspace setup resolves a different `react` realpath than the app.
    BoardSetupDuplicateReact,
}

/// Problem encountered while scanning one canvas file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CanvasFileProblem {
    /// File could not be read safely or had unclosed/malformed syntax.
    Unreadable,
}

/// One discovered `*.canvas.{tsx,jsx}` file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredCanvasFile {
    /// App-relative POSIX file path.
    pub file: String,
    /// Display title (from static `meta.title` or filename stem).
    pub title: String,
    /// Discovered component card exports.
    pub cards: Vec<ScannedCanvasCard>,
    /// Optional readability problem.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<CanvasFileProblem>,
}

/// Successful component discovery output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComponentDiscoveryResult {
    /// App root (`.` or POSIX relative path).
    pub app_root: String,
    /// Discovered canvas files sorted lexicographically.
    pub files: Vec<DiscoveredCanvasFile>,
    /// Optional setup file relative path (`.aiden/canvas/setup.*`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub setup_file: Option<String>,
    /// Optional setup scope (`app` or `workspace`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub setup_scope: Option<SetupScope>,
    /// Optional setup error (`board-setup-duplicate-react`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub setup_error: Option<SetupError>,
    /// True if depth, entry, file, or total-card caps truncated discovery.
    pub truncated: bool,
}

/// Result of [`discover_components`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComponentDiscoveryOutput {
    /// Discovery succeeded.
    Ok(ComponentDiscoveryResult),
    /// App root escaped workspace root or was unreadable.
    Unconfined {
        /// Requested app root.
        app_root: String,
    },
}

/// High-level workspace component discovery status (`DesignComponentDiscovery`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesignComponentDiscovery {
    /// Eligible app discovered cleanly.
    Ok {
        /// App root.
        app_root: String,
        /// Optional framework id.
        framework: Option<FrameworkId>,
        /// Optional setup file.
        setup_file: Option<String>,
        /// Optional setup error.
        setup_error: Option<SetupError>,
        /// Discovered files.
        files: Vec<DiscoveredCanvasFile>,
        /// Whether discovery hit a cap.
        truncated: bool,
    },
    /// App is not a React app.
    NotReact {
        /// App root.
        app_root: String,
        /// Human-readable message.
        message: String,
    },
    /// App framework is not supported for component cards.
    NotSupported {
        /// App root.
        app_root: String,
        /// Human-readable message.
        message: String,
    },
    /// No web app or unreadable root.
    Unavailable {
        /// Optional app root.
        app_root: Option<String>,
        /// Human-readable message.
        message: String,
    },
}

fn confined_root(fs: &dyn RouteFs, workspace_root: &Path, app_root: &str) -> Option<(PathBuf, PathBuf)> {
    let app_real = route_confined_root(fs, workspace_root, app_root)?;
    let ws_real = fs.realpath(workspace_root).ok()?;
    if !is_path_inside(&ws_real, &app_real) {
        return None;
    }
    Some((ws_real, app_real))
}

fn resolve_workspace_react_realpath(fs: &dyn RouteFs, workspace_real: &Path, start_dir: &Path) -> Option<PathBuf> {
    let mut current = start_dir.to_path_buf();
    for _ in 0..64 {
        if !is_path_inside(workspace_real, &current) {
            break;
        }
        let candidate = current.join("node_modules").join("react").join("package.json");
        if let Ok(real) = fs.realpath(&candidate) {
            return Some(real);
        }
        if current == workspace_real {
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

fn confined_read_file(fs: &dyn RouteFs, root_real: &Path, relative_path: &str, cap_bytes: u64) -> Option<String> {
    let segments: Vec<&str> = relative_path.split('/').collect();
    if segments.is_empty() {
        return None;
    }
    let mut current = root_real.to_path_buf();
    for seg in &segments[..segments.len() - 1] {
        current.push(seg);
        let meta = fs.lstat(&current).ok()?;
        if meta.is_symlink || !meta.is_dir {
            return None;
        }
    }
    let target = current.join(segments[segments.len() - 1]);
    let before = fs.lstat(&target).ok()?;
    if before.is_symlink || !before.is_file {
        return None;
    }
    let cap = usize::try_from(cap_bytes).unwrap_or(usize::MAX);
    let handle = fs.read_file(&target, cap)?;
    if handle.dev != before.dev || handle.ino != before.ino {
        return None;
    }
    let after = fs.lstat(&target).ok()?;
    if after.is_symlink || !after.is_file || after.dev != handle.dev || after.ino != handle.ino {
        return None;
    }
    let real = fs.realpath(&target).ok()?;
    if real != target || !is_path_inside(root_real, &real) {
        return None;
    }
    Some(handle.value)
}

fn read_confined_dir(fs: &dyn RouteFs, dir: &Path) -> Option<Vec<RouteDirEntry>> {
    match fs.list_opened(dir) {
        Some(Some(opened)) => {
            let stat = fs.lstat(dir).ok()?;
            if stat.is_symlink || !stat.is_dir || stat.dev != opened.dev || stat.ino != opened.ino {
                return None;
            }
            let real = fs.realpath(dir).ok()?;
            (real == dir).then_some(opened.value)
        }
        Some(None) => None,
        None => {
            let before = fs.lstat(dir).ok()?;
            if before.is_symlink || !before.is_dir {
                return None;
            }
            let entries = fs.readdir(dir).ok()?;
            let after = fs.lstat(dir).ok()?;
            if after.is_symlink || !after.is_dir || after.dev != before.dev || after.ino != before.ino {
                return None;
            }
            let real = fs.realpath(dir).ok()?;
            (real == dir).then_some(entries)
        }
    }
}

fn find_setup_in_root(fs: &dyn RouteFs, root_real: &Path) -> Option<String> {
    for candidate in CANVAS_SETUP_CANDIDATES {
        if confined_read_file(fs, root_real, candidate, ComponentDiscoveryLimits::MAX_SETUP_BYTES).is_some() {
            return Some(candidate.to_owned());
        }
    }
    None
}

/// Discovers `*.canvas.{tsx,jsx}` files and optional `.aiden/canvas/setup.*`
/// for `(workspace_root, app_root)` without executing any code.
pub fn discover_components(workspace_root: &Path, app_root: &str) -> ComponentDiscoveryOutput {
    discover_components_with_fs(workspace_root, app_root, &RealRouteFs)
}

/// Discovers `*.canvas.{tsx,jsx}` files and optional `.aiden/canvas/setup.*`
/// using an injectable confined [`RouteFs`].
pub fn discover_components_with_fs(
    workspace_root: &Path,
    app_root: &str,
    fs: &dyn RouteFs,
) -> ComponentDiscoveryOutput {
    let Some((workspace_real, app_real)) = confined_root(fs, workspace_root, app_root) else {
        return ComponentDiscoveryOutput::Unconfined { app_root: app_root.to_owned() };
    };

    struct QueueItem {
        abs: PathBuf,
        rel: String,
        depth: usize,
    }
    let mut queue = VecDeque::new();
    queue.push_back(QueueItem { abs: app_real.clone(), rel: String::new(), depth: 0 });

    let mut found_files: Vec<String> = Vec::new();
    let mut entries_seen: usize = 0;
    let mut truncated = false;

    while let Some(current) = queue.pop_front() {
        let Some(mut entries) = read_confined_dir(fs, &current.abs) else {
            continue;
        };
        entries.sort_by(|a, b| locale_compare(&a.name, &b.name));

        for entry in entries {
            entries_seen += 1;
            if entries_seen > ComponentDiscoveryLimits::MAX_ENTRIES {
                truncated = true;
                queue.clear();
                break;
            }
            if entry.is_symlink {
                continue;
            }
            let name = entry.name;
            if name.starts_with('.') {
                continue;
            }
            let rel = if current.rel.is_empty() { name.clone() } else { format!("{}/{name}", current.rel) };
            if entry.is_dir {
                let lower = name.to_ascii_lowercase();
                if COMPONENT_DISCOVERY_SKIP_DIRS.contains(&lower.as_str()) {
                    continue;
                }
                if current.depth + 1 > ComponentDiscoveryLimits::MAX_DEPTH {
                    truncated = true;
                    continue;
                }
                queue.push_back(QueueItem { abs: current.abs.join(&name), rel, depth: current.depth + 1 });
                continue;
            }
            if !entry.is_file {
                continue;
            }
            if !is_component_canvas_file(&rel) {
                continue;
            }
            let mut abs_file = app_real.clone();
            for seg in rel.split('/') {
                abs_file.push(seg);
            }
            let ws_rel = to_posix_string(&relative_path(&workspace_real, &abs_file));
            if is_protected_credential_path(&ws_rel, ProtectedPathFinalKind::File) {
                continue;
            }
            if found_files.len() >= ComponentDiscoveryLimits::MAX_FILES {
                truncated = true;
                queue.clear();
                break;
            }
            found_files.push(rel);
        }
    }

    found_files.sort_by(|a, b| locale_compare(a, b));

    let mut files: Vec<DiscoveredCanvasFile> = Vec::with_capacity(found_files.len());
    let mut total_cards: usize = 0;

    for rel in found_files {
        let Some(text) = confined_read_file(fs, &app_real, &rel, ComponentDiscoveryLimits::MAX_FILE_BYTES) else {
            files.push(DiscoveredCanvasFile {
                title: default_canvas_file_title(&rel),
                file: rel,
                cards: Vec::new(),
                problem: Some(CanvasFileProblem::Unreadable),
            });
            continue;
        };
        match scan_canvas_file(&text) {
            ScanCanvasFileResult::Unreadable => {
                files.push(DiscoveredCanvasFile {
                    title: default_canvas_file_title(&rel),
                    file: rel,
                    cards: Vec::new(),
                    problem: Some(CanvasFileProblem::Unreadable),
                });
            }
            ScanCanvasFileResult::Ok { meta, cards } => {
                let room = ComponentDiscoveryLimits::MAX_TOTAL_CARDS.saturating_sub(total_cards);
                let kept_len = cards.len().min(room);
                if kept_len < cards.len() {
                    truncated = true;
                }
                let kept: Vec<ScannedCanvasCard> = cards.into_iter().take(kept_len).collect();
                total_cards += kept.len();
                let title = meta
                    .and_then(|m| m.title)
                    .filter(|t| !t.is_empty())
                    .unwrap_or_else(|| default_canvas_file_title(&rel));
                files.push(DiscoveredCanvasFile { file: rel, title, cards: kept, problem: None });
            }
        }
    }

    let mut setup_file = find_setup_in_root(fs, &app_real);
    let mut setup_scope = setup_file.as_ref().map(|_| SetupScope::App);
    let mut setup_error = None;

    if setup_file.is_none()
        && app_real != workspace_real
        && let Some(ws_setup) = find_setup_in_root(fs, &workspace_real)
    {
        let app_react = resolve_workspace_react_realpath(fs, &workspace_real, &app_real);
        let ws_react = resolve_workspace_react_realpath(fs, &workspace_real, &workspace_real);
        if app_react.is_some() && app_react == ws_react {
            setup_file = Some(ws_setup);
            setup_scope = Some(SetupScope::Workspace);
        } else {
            setup_error = Some(SetupError::BoardSetupDuplicateReact);
        }
    }

    ComponentDiscoveryOutput::Ok(ComponentDiscoveryResult {
        app_root: app_root.to_owned(),
        files,
        setup_file,
        setup_scope,
        setup_error,
        truncated,
    })
}

/// Resolves a discovered `setup_file` + `setup_scope` to an absolute path for the board runner.
pub fn resolve_discovered_setup_path(
    workspace_root: &Path,
    app_root: &str,
    setup_file: Option<&str>,
    setup_scope: Option<SetupScope>,
) -> Option<PathBuf> {
    let setup = setup_file?;
    let mut base = if setup_scope == Some(SetupScope::Workspace) || app_root == "." {
        workspace_root.to_path_buf()
    } else {
        let mut p = workspace_root.to_path_buf();
        for seg in app_root.split('/') {
            p.push(seg);
        }
        p
    };
    for seg in setup.split('/') {
        base.push(seg);
    }
    Some(base)
}

/// Maps a workspace-relative file path to its owning detected app root using longest-prefix matching.
pub fn owning_app_root_for_path<'a>(apps: &'a [&'a str], relative_path: &str) -> Option<&'a str> {
    let normalized = relative_path.trim_start_matches('/');
    let mut best: Option<&'a str> = None;
    let mut best_len: isize = -1;
    for &root in apps {
        if root == "." {
            if best_len < 0 {
                best = Some(".");
                best_len = 0;
            }
            continue;
        }
        let prefix = format!("{root}/");
        if normalized.starts_with(&prefix) && (prefix.len() as isize) > best_len {
            best = Some(root);
            best_len = prefix.len() as isize;
        }
    }
    best
}

/// Board support classifier hook for [`discover_workspace_components_with`].
pub type BoardSupportChecker<'a> = &'a dyn Fn(&Path, &DetectedBoardApp) -> BoardAppSupport;

/// Classifies a workspace app and discovers its `*.canvas.{tsx,jsx}` cards without running user code.
pub fn discover_workspace_components_with(
    workspace_root: &Path,
    app_root: Option<&str>,
    detect: impl FnOnce(&Path) -> Vec<DetectedBoardApp>,
    discover: impl FnOnce(&Path, &str) -> ComponentDiscoveryOutput,
    check_board_support: Option<BoardSupportChecker<'_>>,
) -> DesignComponentDiscovery {
    let apps = detect(workspace_root);
    let chosen = if let Some(target_root) = app_root {
        apps.iter().find(|a| a.root == target_root)
    } else {
        apps.iter()
            .find(|a| {
                a.uses_react
                    && (a.mock
                        || matches!(
                            a.framework,
                            Some(
                                FrameworkId::Vite
                                    | FrameworkId::TanstackRouter
                                    | FrameworkId::ReactRouter
                                    | FrameworkId::Remix
                                    | FrameworkId::TanstackStart
                                    | FrameworkId::Next
                            )
                        ))
            })
            .or_else(|| apps.first())
    };

    let Some(app) = chosen else {
        return DesignComponentDiscovery::Unavailable {
            app_root: None,
            message: "No web app found in this workspace.".to_owned(),
        };
    };

    let eligibility = match check_board_support {
        Some(f) => f(workspace_root, app),
        None => resolve_board_app_support(workspace_root, app),
    };
    match eligibility {
        BoardAppSupport::NotReact => {
            return DesignComponentDiscovery::NotReact {
                app_root: app.root.clone(),
                message: "Component cards require a React app.".to_owned(),
            };
        }
        BoardAppSupport::NotSupported => {
            return DesignComponentDiscovery::NotSupported {
                app_root: app.root.clone(),
                message: "Component cards currently support Vite-family React apps (with vite.config.*) and Next.js React apps."
                    .to_owned(),
            };
        }
        BoardAppSupport::AppVite | BoardAppSupport::BundledVite => {}
    }

    match discover(workspace_root, &app.root) {
        ComponentDiscoveryOutput::Unconfined { .. } => DesignComponentDiscovery::Unavailable {
            app_root: Some(app.root.clone()),
            message: "Could not read component card files in this folder.".to_owned(),
        },
        ComponentDiscoveryOutput::Ok(result) => DesignComponentDiscovery::Ok {
            app_root: result.app_root,
            framework: app.framework,
            setup_file: result.setup_file,
            setup_error: result.setup_error,
            files: result.files,
            truncated: result.truncated,
        },
    }
}

struct CacheEntry {
    at: u64,
    result: ComponentDiscoveryOutput,
}

/// 5 s cached component discovery service with an injectable clock.
#[derive(Clone)]
pub struct ComponentDiscoveryService {
    now: Arc<dyn Fn() -> u64 + Send + Sync>,
    cache: Arc<Mutex<HashMap<String, CacheEntry>>>,
}

impl Default for ComponentDiscoveryService {
    fn default() -> Self {
        Self::new()
    }
}

impl ComponentDiscoveryService {
    /// Create a discovery cache using the system clock.
    pub fn new() -> Self {
        Self::with_clock(epoch_ms)
    }

    /// Create a discovery cache using an injectable clock returning epoch ms.
    pub fn with_clock(now: impl Fn() -> u64 + Send + Sync + 'static) -> Self {
        Self { now: Arc::new(now), cache: Arc::new(Mutex::new(HashMap::new())) }
    }

    fn key_of(workspace_root: &Path, app_root: &str) -> String {
        let resolved = if workspace_root.is_absolute() {
            normalize_lexical(workspace_root)
        } else {
            std::env::current_dir()
                .map(|cwd| normalize_lexical(&cwd.join(workspace_root)))
                .unwrap_or_else(|_| normalize_lexical(workspace_root))
        };
        format!("{}\0{app_root}", resolved.to_string_lossy())
    }

    /// Discover components (serving from cache for 5 s unless `refresh` is true).
    pub fn discover(&self, workspace_root: &Path, app_root: &str, refresh: bool) -> ComponentDiscoveryOutput {
        let key = Self::key_of(workspace_root, app_root);
        let current = (self.now)();
        if !refresh
            && let Ok(guard) = self.cache.lock()
            && let Some(hit) = guard.get(&key)
            && current.saturating_sub(hit.at) < ComponentDiscoveryLimits::CACHE_TTL_MS
        {
            return hit.result.clone();
        }
        let result = discover_components(workspace_root, app_root);
        let stamped = (self.now)();
        if let Ok(mut guard) = self.cache.lock() {
            guard.insert(key, CacheEntry { at: stamped, result: result.clone() });
        }
        result
    }

    /// Invalidate cached discovery for `workspace_root` (one `app_root` or all roots in the workspace).
    pub fn invalidate(&self, workspace_root: &Path, app_root: Option<&str>) {
        let prefix = Self::key_of(workspace_root, "");
        if let Ok(mut guard) = self.cache.lock() {
            if let Some(root) = app_root {
                guard.remove(&format!("{prefix}{root}"));
            } else {
                guard.retain(|k, _| !k.starts_with(&prefix));
            }
        }
    }

    /// Clear the entire cache.
    pub fn clear(&self) {
        if let Ok(mut guard) = self.cache.lock() {
            guard.clear();
        }
    }
}
