//! Finds a workspace's web app candidates on disk (`app-detect.ts`, spec §6.2.1, plan R1–R7).

use std::collections::{BTreeMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};

use aiden_fs::open_no_follow;

use crate::app_server_a::server_core::{
    AppKind, AppReason, DENO_MARKERS, DetectedApp, INSTALL_MARKERS, LOCKFILES, PackageClassification, PackageJson,
    PackageManagerSignals, WebAppDetection, WorkspacePatterns, YarnFlavourHints, classify_package,
    decide_package_manager, installed_marker_managers, is_control_char, is_mock_folder, is_mock_package,
    is_path_inside, lockfile_managers, matches_workspace_pattern, parse_package_json, parse_package_manager_field,
    parse_pnpm_workspace_packages, parse_workspace_pattern, relative_posix, safe_script_names, workspace_patterns,
};

const PACKAGE_JSON_CAP: usize = 512 * 1024;
const PNPM_WORKSPACE_CAP: usize = 64 * 1024;
const YARN_LOCK_HEAD: usize = 512;
const MAX_FOLDER_ENTRIES: usize = 200;
const MAX_CANDIDATES: usize = 100;
const MAX_WALK_LEVELS: usize = 5;
const MAX_NAME: usize = 214;
const FIXED_CONTAINERS: [&str; 2] = ["apps", "packages"];
const FIXED_FOLDERS: [&str; 12] = [
    "web",
    "frontend",
    "site",
    "design-app",
    "design-app-2",
    "design-app-3",
    "design-app-4",
    "design-app-5",
    "design-app-6",
    "design-app-7",
    "design-app-8",
    "design-app-9",
];
const RUNNER_FILES: [&str; 3] = ["nx.json", "turbo.json", "lerna.json"];

/// Options for [`read_bounded`].
#[derive(Debug, Clone, Copy, Default)]
pub struct ReadBoundedOptions {
    /// When true, a file longer than `cap` returns its first `cap` bytes instead of `None`.
    pub head: bool,
}

/// A regular file's text, or `None` when missing, non-regular (symlink, FIFO, socket, device, folder),
/// or longer than `cap` bytes (unless `options.head` is true).
pub fn read_bounded(file_path: &Path, cap: usize, options: ReadBoundedOptions) -> Option<String> {
    let mut file = open_no_follow(file_path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() {
        return None;
    }
    let mut buf = Vec::new();
    let limit = (cap as u64).saturating_add(1);
    file.by_ref().take(limit).read_to_end(&mut buf).ok()?;
    if buf.len() > cap {
        if !options.head {
            return None;
        }
        buf.truncate(cap);
    }
    Some(String::from_utf8_lossy(&buf).into_owned())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LstatKind {
    Dir,
    Other,
}

fn lstat_kind(path: &Path) -> Option<LstatKind> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() {
        return Some(LstatKind::Other);
    }
    Some(if meta.is_dir() { LstatKind::Dir } else { LstatKind::Other })
}

fn path_exists_lstat(path: &Path) -> bool {
    lstat_kind(path).is_some()
}

/// `stat` follows links: a symlinked `node_modules` counts, a dangling one doesn't.
fn is_folder_following_links(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_dir())
}

fn is_scannable_name(name: &str) -> bool {
    name != "node_modules" && !name.starts_with('.') && !name.is_empty()
}

/// Real (non-symlink) subfolders, sorted by name, at most 200.
fn list_folders(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_dir() || ft.is_symlink() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if is_scannable_name(&name) {
            names.push(name);
        }
    }
    names.sort();
    names.truncate(MAX_FOLDER_ENTRIES);
    names
}

/// Every segment is a real folder, never a symlink, dot folder, or `node_modules`.
fn is_real_folder_path(root: &Path, segments: &[&str]) -> bool {
    let mut current = root.to_path_buf();
    for seg in segments {
        if !is_scannable_name(seg) {
            return false;
        }
        current.push(seg);
        if lstat_kind(&current) != Some(LstatKind::Dir) {
            return false;
        }
    }
    true
}

fn to_absolute(root: &Path, rel: &str) -> PathBuf {
    if rel == "." {
        root.to_path_buf()
    } else {
        let mut p = root.to_path_buf();
        for seg in rel.split('/') {
            p.push(seg);
        }
        p
    }
}

struct FolderSignals {
    lockfiles: Vec<String>,
    pnpm_workspace_file: bool,
    deno_marker: bool,
    yarnrc: bool,
    pnp: bool,
    runner_file: bool,
    git: bool,
    lock_head: Option<String>,
    markers: Vec<String>,
    node_modules: bool,
}

fn folder_signals(dir: &Path, check_deno: bool) -> FolderSignals {
    let mut present: HashSet<&str> = HashSet::new();
    let mut check = |name: &'static str| {
        if path_exists_lstat(&dir.join(name)) {
            present.insert(name);
        }
    };
    check("package.json");
    for &(file, _) in LOCKFILES {
        check(file);
    }
    check("pnpm-workspace.yaml");
    check(".yarnrc.yml");
    check(".pnp.cjs");
    check(".git");
    for &file in &RUNNER_FILES {
        check(file);
    }
    if check_deno {
        for &file in DENO_MARKERS {
            check(file);
        }
    }
    let mut markers = Vec::new();
    let nm = dir.join("node_modules");
    for &(file, _) in INSTALL_MARKERS {
        if path_exists_lstat(&nm.join(file)) {
            markers.push(file.to_owned());
        }
    }
    let lockfiles: Vec<String> =
        LOCKFILES.iter().filter(|&&(file, _)| present.contains(file)).map(|&(file, _)| file.to_owned()).collect();
    let lock_head = if present.contains("yarn.lock") {
        read_bounded(&dir.join("yarn.lock"), YARN_LOCK_HEAD, ReadBoundedOptions { head: true })
    } else {
        None
    };
    FolderSignals {
        lockfiles,
        pnpm_workspace_file: present.contains("pnpm-workspace.yaml"),
        deno_marker: DENO_MARKERS.iter().any(|file| present.contains(file)),
        yarnrc: present.contains(".yarnrc.yml"),
        pnp: present.contains(".pnp.cjs"),
        runner_file: RUNNER_FILES.iter().any(|file| present.contains(file)),
        git: present.contains(".git"),
        lock_head,
        markers,
        node_modules: is_folder_following_links(&nm),
    }
}

fn has_own_signal(signals: &FolderSignals) -> bool {
    !signals.lockfiles.is_empty() || signals.pnpm_workspace_file
}

fn manager_signals(
    signals: &FolderSignals,
    field: Option<&serde_json::Value>,
    levels_up: usize,
) -> PackageManagerSignals {
    PackageManagerSignals {
        field: parse_package_manager_field(field),
        lockfiles: lockfile_managers(&signals.lockfiles),
        installed_markers: installed_marker_managers(&signals.markers),
        pnpm_workspace_file: signals.pnpm_workspace_file,
        deno_marker: signals.deno_marker,
        yarn_flavour_hints: YarnFlavourHints {
            yarnrc: signals.yarnrc,
            pnp: signals.pnp,
            lock_head: signals.lock_head.clone(),
        },
        levels_up,
    }
}

fn read_package(dir: &Path) -> Option<PackageJson> {
    let text = read_bounded(&dir.join("package.json"), PACKAGE_JSON_CAP, ReadBoundedOptions::default())?;
    parse_package_json(&text)
}

fn read_pnpm_workspace(root: &Path) -> Option<Vec<String>> {
    let text = read_bounded(&root.join("pnpm-workspace.yaml"), PNPM_WORKSPACE_CAP, ReadBoundedOptions::default())?;
    parse_pnpm_workspace_packages(&text)
}

/// The root's own workspace patterns (`package.json` `workspaces` and `pnpm-workspace.yaml`).
pub fn read_workspace_patterns(root: &Path) -> WorkspacePatterns {
    workspace_patterns(read_package(root).as_ref(), read_pnpm_workspace(root).as_deref())
}

fn declares_member(dir: &Path, rel: &str) -> bool {
    let patterns = read_workspace_patterns(dir);
    patterns.include.iter().any(|p| matches_workspace_pattern(rel, p))
        && !patterns.exclude.iter().any(|p| matches_workspace_pattern(rel, p))
}

fn enclosing_signals(root: &Path, stop_at: Option<&Path>, home_dir: Option<&Path>) -> Option<(FolderSignals, usize)> {
    let real_root = std::fs::canonicalize(root).ok()?;
    let mut fences: Vec<PathBuf> = Vec::new();
    if let Some(p) = stop_at.and_then(|s| std::fs::canonicalize(s).ok()) {
        fences.push(p);
    }
    if let Some(p) = home_dir.and_then(|h| std::fs::canonicalize(h).ok()) {
        fences.push(p);
    }
    let mut dir = real_root.clone();
    for level in 1..=MAX_WALK_LEVELS {
        let parent = dir.parent()?;
        if parent == dir {
            return None;
        }
        dir = parent.to_path_buf();
        if fences.iter().any(|fence| is_path_inside(&dir, fence)) {
            return None;
        }
        let signals = folder_signals(&dir, false);
        if has_own_signal(&signals) {
            let rel = relative_posix(&dir, &real_root);
            return declares_member(&dir, &rel).then_some((signals, level));
        }
        if signals.git {
            return None;
        }
    }
    None
}

fn package_name(pkg: Option<&PackageJson>) -> Option<String> {
    let raw = pkg?.get("name")?.as_str()?;
    let cleaned: String = raw.chars().filter(|&c| !is_control_char(c)).take(MAX_NAME).collect();
    if cleaned.is_empty() { None } else { Some(cleaned) }
}

fn find_candidates(root: &Path, patterns: &WorkspacePatterns) -> BTreeMap<String, bool> {
    let mut found: BTreeMap<String, bool> = BTreeMap::new();
    let mut consider = |rel: String, via_pattern: bool| {
        let dir = to_absolute(root, &rel);
        let mut admitted = path_exists_lstat(&dir.join("package.json"));
        if !admitted {
            for &marker in DENO_MARKERS {
                if path_exists_lstat(&dir.join(marker)) {
                    admitted = true;
                    break;
                }
            }
        }
        if admitted {
            let prev = found.get(&rel).copied().unwrap_or(false);
            found.insert(rel, prev || via_pattern);
        }
    };

    consider(".".to_owned(), false);
    for container in FIXED_CONTAINERS {
        if !is_real_folder_path(root, &[container]) {
            continue;
        }
        for name in list_folders(&root.join(container)) {
            consider(format!("{container}/{name}"), false);
        }
    }
    for folder in FIXED_FOLDERS {
        if is_real_folder_path(root, &[folder]) {
            consider(folder.to_owned(), false);
        }
    }

    for pattern in &patterns.include {
        let Some(shape) = parse_workspace_pattern(pattern) else {
            continue;
        };
        let parent_refs: Vec<&str> = shape.parent.iter().map(String::as_str).collect();
        if !is_real_folder_path(root, &parent_refs) {
            continue;
        }
        if !shape.wildcard {
            let mut full_segs = parent_refs;
            full_segs.push(shape.last.as_str());
            if is_real_folder_path(root, &full_segs) {
                consider(pattern.clone(), true);
            }
            continue;
        }
        let mut parent_dir = root.to_path_buf();
        for seg in &shape.parent {
            parent_dir.push(seg);
        }
        let parent_rel = shape.parent.join("/");
        for name in list_folders(&parent_dir) {
            let rel = if parent_rel.is_empty() { name } else { format!("{parent_rel}/{name}") };
            if matches_workspace_pattern(&rel, pattern) {
                consider(rel, true);
            }
        }
    }

    let keys: Vec<String> = found.keys().cloned().collect();
    for rel in keys {
        if rel == "." || !patterns.exclude.iter().any(|p| matches_workspace_pattern(&rel, p)) {
            continue;
        }
        if is_mock_folder(&rel) {
            found.insert(rel, false);
        } else {
            found.remove(&rel);
        }
    }
    found
}

/// Options for [`detect_web_app`].
#[derive(Debug, Clone, Default)]
pub struct DetectWebAppOptions {
    /// Fence directory above which the enclosing-repo walk stops.
    pub stop_at: Option<PathBuf>,
    /// Home directory fence for the enclosing-repo walk.
    pub home_dir: Option<PathBuf>,
}

/// The workspace's app candidates, each classified (R4), with its package manager (R5),
/// install root (R6), and install state (R7).
pub fn detect_web_app(root: &Path, options: &DetectWebAppOptions) -> WebAppDetection {
    if !std::fs::metadata(root).is_ok_and(|m| m.is_dir()) {
        return WebAppDetection { apps: Vec::new(), truncated: false };
    }
    let root_pkg = read_package(root);
    let patterns = workspace_patterns(root_pkg.as_ref(), read_pnpm_workspace(root).as_deref());
    let found = find_candidates(root, &patterns);
    let mut ordered: Vec<String> = found.keys().cloned().collect();
    ordered.sort_by(|a, b| {
        if a == "." && b != "." {
            std::cmp::Ordering::Less
        } else if b == "." && a != "." {
            std::cmp::Ordering::Greater
        } else {
            a.cmp(b)
        }
    });
    let truncated = ordered.len() > MAX_CANDIDATES;

    let root_signals = folder_signals(root, true);
    let root_has_signal = has_own_signal(&root_signals)
        || root_signals.deno_marker
        || parse_package_manager_field(root_pkg.as_ref().and_then(|p| p.get("packageManager"))).is_some();
    let enclosing = if root_has_signal || root_signals.git {
        None
    } else {
        enclosing_signals(root, options.stop_at.as_deref(), options.home_dir.as_deref())
    };

    let mut apps = Vec::new();
    for rel in ordered.into_iter().take(MAX_CANDIDATES) {
        let dir = to_absolute(root, &rel);
        let pkg = if rel == "." { root_pkg.clone() } else { read_package(&dir) };
        let own = if rel == "." { None } else { Some(folder_signals(&dir, true)) };
        let own_ref = own.as_ref().unwrap_or(&root_signals);
        let member = rel != "." && !has_own_signal(own_ref) && found.get(&rel).copied() == Some(true);
        let install_root = if member { ".".to_owned() } else { rel.clone() };
        let install_signals = if member { &root_signals } else { own_ref };
        let field = pkg
            .as_ref()
            .and_then(|p| p.get("packageManager"))
            .or_else(|| if member { root_pkg.as_ref().and_then(|p| p.get("packageManager")) } else { None });

        let mut signals = manager_signals(install_signals, field, 0);
        let mut installed = install_signals.node_modules || install_signals.pnp;
        let empty = signals.field.is_none()
            && signals.lockfiles.is_empty()
            && !signals.pnpm_workspace_file
            && !signals.deno_marker;
        if empty && let Some((ref enc_signals, levels_up)) = enclosing {
            signals = manager_signals(enc_signals, None, levels_up);
            installed = installed || enc_signals.node_modules || enc_signals.pnp;
        }

        let no_package_json = pkg.is_none() && !path_exists_lstat(&dir.join("package.json"));
        let classification: PackageClassification = if no_package_json {
            PackageClassification {
                kind: AppKind::None,
                reason: AppReason::NoPackageJson,
                desktop_shell: None,
                framework: None,
                script: None,
                uses_react: false,
            }
        } else {
            classify_package(pkg.as_ref(), own_ref.runner_file, rel == "." && !patterns.include.is_empty())
        };
        let name = package_name(pkg.as_ref());
        let scripts = pkg.as_ref().map(safe_script_names).unwrap_or_default();
        let mock = (is_mock_folder(&rel) && is_mock_package(pkg.as_ref())).then_some(true);
        apps.push(DetectedApp {
            root: rel,
            name,
            kind: classification.kind,
            reason: classification.reason,
            desktop_shell: classification.desktop_shell,
            framework: classification.framework,
            script: classification.script,
            scripts,
            uses_react: classification.uses_react,
            package_manager: decide_package_manager(&signals),
            install_root,
            installed,
            mock,
        });
    }
    WebAppDetection { apps, truncated }
}
