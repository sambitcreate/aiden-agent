//! Reads what a launch consent covers from disk (`app-fingerprint.ts`, plan 2b D5).

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use aiden_design_core::design_app::PackageManagerName;
use aiden_fs::{io_code, open_no_follow};
use sha2::{Digest, Sha256};

use crate::app_server_a::app_detect::{ReadBoundedOptions, read_bounded};
use crate::app_server_a::app_launch_core::{LaunchSurface, launch_fingerprint};
use crate::app_server_a::server_core::{
    DetectedApp, MAX_JOB_COMMAND_CHARS, PackageJson, PackageManagerInfo, PackageManagerSource, install_command,
    is_path_inside, normalize_path, parse_package_json, parse_yarnrc_yarn_path, relative_posix, run_script_command,
};

const RC_CAP: usize = 1024 * 1024;
const LOCK_CAP: usize = 64 * 1024 * 1024;
const PACKAGE_JSON_CAP: usize = 512 * 1024;
const RC_FILES: [&str; 6] = [".npmrc", ".yarnrc", ".yarnrc.yml", "pnpm-workspace.yaml", ".pnpmfile.cjs", "bunfig.toml"];
const CONFIG_BASES: [&str; 8] = [
    "vite.config",
    "next.config",
    "astro.config",
    "react-router.config",
    "remix.config",
    "nuxt.config",
    "gatsby-config",
    "gatsby-node",
];
const CONFIG_EXTENSIONS: [&str; 6] = ["js", "mjs", "cjs", "ts", "mts", "cts"];
const INSTALL_LIFECYCLE: [&str; 6] = ["preinstall", "install", "postinstall", "preprepare", "prepare", "postprepare"];
const MAX_FILE_NAME: usize = 200;

fn config_files() -> Vec<String> {
    let mut out = Vec::with_capacity(CONFIG_BASES.len() * CONFIG_EXTENSIONS.len() + 1);
    for base in CONFIG_BASES {
        for ext in CONFIG_EXTENSIONS {
            out.push(format!("{base}.{ext}"));
        }
    }
    out.push("angular.json".to_owned());
    out
}

/// Result of [`hash_bounded`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HashResult {
    /// Regular file hashed successfully.
    Hash(String),
    /// Symlink, FIFO, directory, oversize, or other read failure.
    Unreadable,
    /// File does not exist (`ENOENT`).
    Missing,
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(64);
    for byte in digest {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

/// SHA-256 of a regular file of at most `cap` bytes, opened with `O_NOFOLLOW | O_NONBLOCK`.
pub fn hash_bounded(file_path: &Path, cap: usize) -> HashResult {
    let mut file = match open_no_follow(file_path) {
        Ok(f) => f,
        Err(err) => {
            if io_code(&err) == Some("ENOENT") || err.kind() == std::io::ErrorKind::NotFound {
                return HashResult::Missing;
            }
            return HashResult::Unreadable;
        }
    };
    let Ok(meta) = file.metadata() else {
        return HashResult::Unreadable;
    };
    if !meta.is_file() {
        return HashResult::Unreadable;
    }
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1024 * 1024];
    let mut total = 0usize;
    loop {
        match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => {
                total = total.saturating_add(n);
                if total > cap {
                    return HashResult::Unreadable;
                }
                hasher.update(&buffer[..n]);
            }
            Err(_) => return HashResult::Unreadable,
        }
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        hex.push_str(&format!("{byte:02x}"));
    }
    HashResult::Hash(hex)
}

/// Script displayed on the launch consent card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchScriptEntry {
    /// Display script name (e.g. `"dev"`, `"postinstall (.)"`).
    pub name: String,
    /// Script command text.
    pub text: String,
}

/// Device/inode identities for the validated app and install folders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchDirIds {
    /// Identity of the app folder.
    pub app: String,
    /// Identity of the install folder.
    pub install: String,
}

/// The real app and install folders a read validated, with their device and inode identities.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchDirs {
    /// Real path of app folder.
    pub app: PathBuf,
    /// Real path of install folder.
    pub install: PathBuf,
    /// Folder identities at read time.
    pub ids: LaunchDirIds,
}

/// A folder's exact 64-bit `dev:ino` identity.
pub fn folder_identity(dev: u64, ino: u64) -> String {
    format!("{dev}:{ino}")
}

fn dir_id(dir: &Path) -> Result<String, String> {
    let meta = std::fs::symlink_metadata(dir).map_err(|e| e.to_string())?;
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return Err("Not a folder.".to_owned());
    }
    Ok(folder_identity(meta.dev(), meta.ino()))
}

/// Whether each validated folder is still at its own real path with the same `dev:ino`.
pub fn launch_dirs_unchanged(dirs: &LaunchDirs) -> bool {
    let pairs = [(&dirs.app, &dirs.ids.app), (&dirs.install, &dirs.ids.install)];
    for (path, expected_id) in pairs {
        let Ok(real) = std::fs::canonicalize(path) else {
            return false;
        };
        if &real != path {
            return false;
        }
        let Ok(id) = dir_id(path) else {
            return false;
        };
        if &id != expected_id {
            return false;
        }
    }
    true
}

/// Launch surface read cleanly from disk.
#[derive(Debug, Clone, PartialEq)]
pub struct LaunchSurfaceRead {
    /// SHA-256 fingerprint of `surface`.
    pub fingerprint: String,
    /// Canonical launch surface.
    pub surface: LaunchSurface,
    /// Scripts that will or may run.
    pub scripts: Vec<LaunchScriptEntry>,
    /// Present rc, workspace, and config files relative to workspace (sorted, deduplicated).
    pub launch_files: Vec<String>,
    /// Optional package name.
    pub package_name: Option<String>,
    /// Lockfile hash, or install root `package.json` hash when there is no lockfile.
    pub lock_hash: String,
    /// Validated real app and install folders.
    pub dirs: LaunchDirs,
}

/// Refusal returned by [`read_launch_surface`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchSurfaceProblem {
    /// A launch file is a symlink, FIFO, folder, or over its size cap.
    LaunchFileUnreadable {
        /// Workspace-relative file name (capped to 200 chars).
        file: String,
    },
    /// A script exceeds `MAX_JOB_COMMAND_CHARS`.
    ScriptTooLong,
}

/// Outcome of [`read_launch_surface`].
#[derive(Debug, Clone, PartialEq)]
pub enum LaunchSurfaceOutcome {
    /// Surface read cleanly.
    Read(Box<LaunchSurfaceRead>),
    /// Refused for safety/size reasons.
    Problem(LaunchSurfaceProblem),
    /// Unexpected invariant/IO error (e.g. app outside workspace or missing script).
    Error(String),
}

fn script_text(pkg: Option<&PackageJson>, name: &str) -> Option<String> {
    pkg?.get("scripts")?.as_object()?.get(name)?.as_str().map(str::to_owned)
}

fn join_rel(root: &Path, rel: &str) -> PathBuf {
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

fn clip_chars(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

/// Read the launch surface of a detected app from disk.
pub fn read_launch_surface(workspace_root: &Path, app: &DetectedApp) -> LaunchSurfaceOutcome {
    let real_root = match std::fs::canonicalize(workspace_root) {
        Ok(p) => p,
        Err(e) => return LaunchSurfaceOutcome::Error(e.to_string()),
    };
    let rel_name = |absolute: &Path| relative_posix(&real_root, absolute);
    let app_dir = match std::fs::canonicalize(join_rel(&real_root, &app.root)) {
        Ok(p) => p,
        Err(e) => return LaunchSurfaceOutcome::Error(e.to_string()),
    };
    let install_dir = match std::fs::canonicalize(join_rel(&real_root, &app.install_root)) {
        Ok(p) => p,
        Err(e) => return LaunchSurfaceOutcome::Error(e.to_string()),
    };
    if !is_path_inside(&real_root, &app_dir) || !is_path_inside(&real_root, &install_dir) {
        return LaunchSurfaceOutcome::Error("The app is outside the workspace.".to_owned());
    }

    let mut files: Vec<(String, String)> = Vec::new();
    let mut launch_files: BTreeSet<String> = BTreeSet::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();

    let mut hash_file = |absolute: &Path, cap: usize, listed: bool| -> Result<Option<String>, LaunchSurfaceProblem> {
        let name = clip_chars(&rel_name(absolute), MAX_FILE_NAME);
        if seen.contains(absolute) {
            let existing = files.iter().find(|(k, _)| k == &name).map(|(_, v)| v.clone());
            return Ok(existing.filter(|v| v != "missing"));
        }
        seen.insert(absolute.to_path_buf());
        match hash_bounded(absolute, cap) {
            HashResult::Unreadable => Err(LaunchSurfaceProblem::LaunchFileUnreadable { file: name }),
            HashResult::Missing => {
                files.push((name, "missing".to_owned()));
                Ok(None)
            }
            HashResult::Hash(h) => {
                if listed && !name.starts_with("..") {
                    launch_files.insert(name.clone());
                }
                files.push((name, h.clone()));
                Ok(Some(h))
            }
        }
    };

    let read_package = |dir: &Path| -> Result<Option<PackageJson>, LaunchSurfaceProblem> {
        let file = dir.join("package.json");
        let Some(text) = read_bounded(&file, PACKAGE_JSON_CAP, ReadBoundedOptions::default()) else {
            return Err(LaunchSurfaceProblem::LaunchFileUnreadable { file: rel_name(&file) });
        };
        Ok(parse_package_json(&text))
    };

    let app_pkg = match read_package(&app_dir) {
        Ok(p) => p,
        Err(prob) => return LaunchSurfaceOutcome::Problem(prob),
    };
    let install_pkg = if install_dir == app_dir {
        app_pkg.clone()
    } else {
        match read_package(&install_dir) {
            Ok(p) => p,
            Err(prob) => return LaunchSurfaceOutcome::Problem(prob),
        }
    };

    let Some(script) = app.script.as_deref() else {
        return LaunchSurfaceOutcome::Error("This app has no dev script to run.".to_owned());
    };
    let mut scripts: BTreeMap<String, Option<String>> = BTreeMap::new();
    let mut shown: Vec<LaunchScriptEntry> = Vec::new();
    let pre_script = format!("pre{script}");
    let post_script = format!("post{script}");
    let mut app_script_names = vec![script, pre_script.as_str(), post_script.as_str()];
    app_script_names.extend_from_slice(&INSTALL_LIFECYCLE);
    for name in app_script_names {
        let text = script_text(app_pkg.as_ref(), name);
        scripts.insert(format!("app:{name}"), text.clone());
        if let Some(text) = text {
            shown.push(LaunchScriptEntry { name: name.to_owned(), text });
        }
    }
    for name in INSTALL_LIFECYCLE {
        let text = script_text(install_pkg.as_ref(), name);
        scripts.insert(format!("install:{name}"), text.clone());
        if let Some(text) = text
            && install_dir != app_dir
        {
            shown.push(LaunchScriptEntry { name: format!("{name} ({})", app.install_root), text });
        }
    }
    if shown.iter().any(|entry| aiden_core::utf16_len(&entry.text) > MAX_JOB_COMMAND_CHARS) {
        return LaunchSurfaceOutcome::Problem(LaunchSurfaceProblem::ScriptTooLong);
    }

    let mut lock_dir = install_dir.clone();
    for _ in 0..app.package_manager.lockfile_levels_up {
        if let Some(parent) = lock_dir.parent() {
            lock_dir = parent.to_path_buf();
        }
    }
    let lock_hash = if let Some(lockfile) = app.package_manager.lockfile.as_deref() {
        match hash_file(&lock_dir.join(lockfile), LOCK_CAP, false) {
            Ok(h) => h,
            Err(prob) => return LaunchSurfaceOutcome::Problem(prob),
        }
    } else {
        None
    };

    let stop_dir = if app.package_manager.lockfile.is_some() { &lock_dir } else { &install_dir };
    let mut folders: Vec<PathBuf> = Vec::new();
    let mut dir = app_dir.clone();
    loop {
        folders.push(dir.clone());
        let parent = dir.parent().map(Path::to_path_buf);
        if &dir == stop_dir || !is_path_inside(stop_dir, &dir) || parent.as_deref() == Some(dir.as_path()) {
            break;
        }
        match parent {
            Some(p) => dir = p,
            None => break,
        }
    }
    if !folders.contains(stop_dir) {
        folders.push(stop_dir.clone());
    }
    for folder in &folders {
        for name in RC_FILES {
            if let Err(prob) = hash_file(&folder.join(name), RC_CAP, true) {
                return LaunchSurfaceOutcome::Problem(prob);
            }
        }
        let yarnrc = folder.join(".yarnrc.yml");
        if let Some(text) = read_bounded(&yarnrc, RC_CAP, ReadBoundedOptions::default())
            && let Some(yarn_path) = parse_yarnrc_yarn_path(&text)
        {
            let resolved = normalize_path(&folder.join(&yarn_path));
            if let Err(prob) = hash_file(&resolved, LOCK_CAP, false) {
                return LaunchSurfaceOutcome::Problem(prob);
            }
        }
    }

    for name in config_files() {
        let absolute = app_dir.join(&name);
        if matches!(hash_bounded(&absolute, RC_CAP), HashResult::Missing) {
            continue;
        }
        if let Err(prob) = hash_file(&absolute, RC_CAP, true) {
            return LaunchSurfaceOutcome::Problem(prob);
        }
    }

    let package_json_hash = hash_bounded(&install_dir.join("package.json"), PACKAGE_JSON_CAP);
    let info = &app.package_manager;
    let install_argv = if info.name.is_some() {
        install_command(info).ok().map(|cmd| {
            let mut argv = vec![cmd.command.as_str().to_owned()];
            argv.extend(cmd.args);
            argv
        })
    } else {
        None
    };
    let run_argv = if info.name.is_some() {
        run_script_command(info, script, &[])
            .ok()
            .map(|cmd| {
                let mut argv = vec![cmd.command.as_str().to_owned()];
                argv.extend(cmd.args);
                argv
            })
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    let surface = LaunchSurface {
        checkout: real_root.to_string_lossy().into_owned(),
        app_root: app.root.clone(),
        install_root: app.install_root.clone(),
        lockfile_levels_up: info.lockfile_levels_up,
        manager: info.name,
        yarn: info.yarn,
        script: script.to_owned(),
        scripts,
        package_manager: (
            app_pkg.as_ref().and_then(|p| p.get("packageManager").cloned()),
            install_pkg.as_ref().and_then(|p| p.get("packageManager").cloned()),
        ),
        dev_engines: (
            app_pkg.as_ref().and_then(|p| p.get("devEngines").cloned()),
            install_pkg.as_ref().and_then(|p| p.get("devEngines").cloned()),
        ),
        install_argv,
        run_argv,
        files,
    };

    let (app_id, install_id) = match (dir_id(&app_dir), dir_id(&install_dir)) {
        (Ok(a), Ok(i)) => (a, i),
        (Err(e), _) | (_, Err(e)) => return LaunchSurfaceOutcome::Error(e),
    };

    let final_lock_hash = lock_hash.unwrap_or_else(|| match package_json_hash {
        HashResult::Hash(h) => h,
        _ => "none".to_owned(),
    });

    LaunchSurfaceOutcome::Read(Box::new(LaunchSurfaceRead {
        fingerprint: launch_fingerprint(&surface),
        surface,
        scripts: shown,
        launch_files: launch_files.into_iter().collect(),
        package_name: app.name.clone(),
        lock_hash: final_lock_hash,
        dirs: LaunchDirs { app: app_dir, install: install_dir, ids: LaunchDirIds { app: app_id, install: install_id } },
    }))
}

/// 3d (S107): the launch fingerprint a design app's folder has when it holds exactly `files`.
pub fn written_mock_launch_fingerprint(
    checkout: &str,
    folder: &str,
    files: &BTreeMap<String, Vec<u8>>,
) -> Option<String> {
    let pkg_bytes = files.get("package.json")?;
    let lock = files.get("package-lock.json")?;
    if files.contains_key(".yarnrc.yml") {
        return None;
    }
    let pkg_text = String::from_utf8_lossy(pkg_bytes);
    let pkg = parse_package_json(&pkg_text)?;
    let script = "dev";
    script_text(Some(&pkg), script)?;

    let mut scripts: BTreeMap<String, Option<String>> = BTreeMap::new();
    let pre_script = format!("pre{script}");
    let post_script = format!("post{script}");
    let mut app_names = vec![script, pre_script.as_str(), post_script.as_str()];
    app_names.extend_from_slice(&INSTALL_LIFECYCLE);
    for name in app_names {
        scripts.insert(format!("app:{name}"), script_text(Some(&pkg), name));
    }
    for name in INSTALL_LIFECYCLE {
        scripts.insert(format!("install:{name}"), script_text(Some(&pkg), name));
    }

    let named = |name: &str| format!("{folder}/{name}");
    let mut hashed_files: Vec<(String, String)> = vec![(named("package-lock.json"), sha256_hex(lock))];
    for name in RC_FILES {
        let value = match files.get(name) {
            Some(bytes) => sha256_hex(bytes),
            None => "missing".to_owned(),
        };
        hashed_files.push((named(name), value));
    }
    for name in config_files() {
        if let Some(bytes) = files.get(&name) {
            hashed_files.push((named(&name), sha256_hex(bytes)));
        }
    }

    let info = PackageManagerInfo {
        name: Some(PackageManagerName::Npm),
        source: PackageManagerSource::Lockfile,
        lockfile: Some("package-lock.json".to_owned()),
        lockfile_levels_up: 0,
        conflict: None,
        field: None,
        unsupported: None,
        yarn: None,
    };
    let install = install_command(&info).ok()?;
    let run = run_script_command(&info, script, &[]).ok()?;
    let mut install_argv = vec![install.command.as_str().to_owned()];
    install_argv.extend(install.args);
    let mut run_argv = vec![run.command.as_str().to_owned()];
    run_argv.extend(run.args);

    Some(launch_fingerprint(&LaunchSurface {
        checkout: checkout.to_owned(),
        app_root: folder.to_owned(),
        install_root: folder.to_owned(),
        lockfile_levels_up: 0,
        manager: Some(PackageManagerName::Npm),
        yarn: None,
        script: script.to_owned(),
        scripts,
        package_manager: (pkg.get("packageManager").cloned(), pkg.get("packageManager").cloned()),
        dev_engines: (pkg.get("devEngines").cloned(), pkg.get("devEngines").cloned()),
        install_argv: Some(install_argv),
        run_argv,
        files: hashed_files,
    }))
}
