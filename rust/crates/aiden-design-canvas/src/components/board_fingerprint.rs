//! Confined launch surface hash for the component board consent card
//! (`main/services/design-canvas/components/board-fingerprint.ts`).

use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};

use aiden_tools::model_file_policy::{ProtectedPathFinalKind, is_protected_credential_path};
use serde::{Deserialize, Serialize};

use super::common::{
    DesignBoardRuntime, HashResult, clip_chars, folder_identity, hash_bounded, is_path_inside, parse_package_json,
    read_bounded, relative_path, sha256_hex, to_posix_string,
};
use super::tsconfig_paths::read_confined_tsconfig_chain;

const RC_CAP: u64 = 1024 * 1024;
const LOCK_CAP: u64 = 64 * 1024 * 1024;
const PACKAGE_JSON_CAP: u64 = 512 * 1024;
const MAX_FILE_NAME: usize = 200;

const RC_FILES: [&str; 6] = [".npmrc", ".yarnrc", ".yarnrc.yml", "pnpm-workspace.yaml", ".pnpmfile.cjs", "bunfig.toml"];
const LOCKFILES: [&str; 5] = ["package-lock.json", "pnpm-lock.yaml", "yarn.lock", "bun.lock", "bun.lockb"];
const CONFIG_EXTS: [&str; 6] = ["js", "mjs", "cjs", "ts", "mts", "cts"];
const APP_VITE_CONFIG_BASES: [&str; 3] = ["vite.config", "postcss.config", "tailwind.config"];
const BUNDLED_VITE_CONFIG_BASES: [&str; 2] = ["postcss.config", "tailwind.config"];
const EXTRA_CONFIGS: [&str; 3] = ["tsconfig.json", "jsconfig.json", "aiden.mock.json"];

/// Options for [`read_board_surface`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BoardSurfaceOptions {
    /// Board runtime (`app-vite` default).
    pub runtime: Option<DesignBoardRuntime>,
    /// Bundled runner lock hash (incorporated into `bundled-vite` fingerprint).
    pub bundled_lock_hash: Option<String>,
}

/// Device:inode identity snapshot of validated board directories.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardSurfaceDirIds {
    /// `dev:ino` identity of `app`.
    pub app: String,
}

/// Validated real app directory and its inode identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardSurfaceDirs {
    /// Realpath of the app directory.
    pub app: PathBuf,
    /// Inode identities.
    pub ids: BoardSurfaceDirIds,
}

/// Successful launch surface read for a component board.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardSurfaceRead {
    /// SHA-256 hex digest of the canonical surface payload.
    pub fingerprint: String,
    /// Sorted, deduplicated relative launch file names present on disk.
    pub launch_files: Vec<String>,
    /// Optional `name` from the app's `package.json`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub package_name: Option<String>,
    /// Validated directory identity.
    pub dirs: BoardSurfaceDirs,
}

/// Failure reading a board launch surface (`launch-file-unreadable`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardSurfaceProblem {
    /// Always `"launch-file-unreadable"`.
    pub problem: String,
    /// Relative path of the offending file.
    pub file: String,
}

/// Output of [`read_board_surface`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoardSurfaceResult {
    /// Launch surface read cleanly.
    Ok(BoardSurfaceRead),
    /// Refused due to unreadable/symlinked/oversized launch file.
    Problem(BoardSurfaceProblem),
}

/// Verify the validated app directory is still the same real directory and inode.
pub fn board_dirs_unchanged(dirs: &BoardSurfaceDirs) -> bool {
    let Ok(real) = std::fs::canonicalize(&dirs.app) else {
        return false;
    };
    if real != dirs.app {
        return false;
    }
    let Ok(meta) = std::fs::symlink_metadata(&dirs.app) else {
        return false;
    };
    if !meta.is_dir() {
        return false;
    }
    folder_identity(&meta) == dirs.ids.app
}

fn rel_name(real_root: &Path, absolute: &Path) -> String {
    let rel = to_posix_string(&relative_path(real_root, absolute));
    if rel.is_empty() { ".".to_owned() } else { rel }
}

fn board_config_files(runtime: DesignBoardRuntime) -> Vec<String> {
    let bases: &[&str] = match runtime {
        DesignBoardRuntime::BundledVite => &BUNDLED_VITE_CONFIG_BASES,
        DesignBoardRuntime::AppVite => &APP_VITE_CONFIG_BASES,
    };
    let mut out = Vec::with_capacity(bases.len() * CONFIG_EXTS.len() + EXTRA_CONFIGS.len());
    for base in bases {
        for ext in CONFIG_EXTS {
            out.push(format!("{base}.{ext}"));
        }
    }
    for extra in EXTRA_CONFIGS {
        out.push(extra.to_owned());
    }
    out
}

/// Read the confined launch surface and fingerprint for `(workspace_root, app_root)`.
pub fn read_board_surface(workspace_root: &Path, app_root: &str, options: &BoardSurfaceOptions) -> BoardSurfaceResult {
    let runtime = options.runtime.unwrap_or(DesignBoardRuntime::AppVite);
    let Ok(real_root) = std::fs::canonicalize(workspace_root) else {
        return BoardSurfaceResult::Problem(BoardSurfaceProblem {
            problem: "launch-file-unreadable".to_owned(),
            file: app_root.to_owned(),
        });
    };

    let app_candidate = if app_root == "." {
        real_root.clone()
    } else {
        let mut p = real_root.clone();
        for seg in app_root.split('/') {
            p.push(seg);
        }
        p
    };
    let Ok(app_dir) = std::fs::canonicalize(&app_candidate) else {
        return BoardSurfaceResult::Problem(BoardSurfaceProblem {
            problem: "launch-file-unreadable".to_owned(),
            file: app_root.to_owned(),
        });
    };
    if !is_path_inside(&real_root, &app_dir) {
        return BoardSurfaceResult::Problem(BoardSurfaceProblem {
            problem: "launch-file-unreadable".to_owned(),
            file: app_root.to_owned(),
        });
    }

    let mut entries: Vec<(String, String)> = Vec::new();
    let mut launch_files: BTreeSet<String> = BTreeSet::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();

    let hash_file = |absolute: &Path,
                     cap: u64,
                     listed: bool,
                     entries: &mut Vec<(String, String)>,
                     launch_files: &mut BTreeSet<String>,
                     seen: &mut HashSet<PathBuf>|
     -> Result<(), BoardSurfaceProblem> {
        let raw_name = rel_name(&real_root, absolute);
        let name = clip_chars(&raw_name, MAX_FILE_NAME).to_owned();
        if !seen.insert(absolute.to_path_buf()) {
            return Ok(());
        }
        match hash_bounded(absolute, cap) {
            HashResult::Unreadable => {
                Err(BoardSurfaceProblem { problem: "launch-file-unreadable".to_owned(), file: name })
            }
            HashResult::Hash(hash) => {
                if listed && !name.starts_with("..") {
                    launch_files.insert(name.clone());
                }
                entries.push((name, hash));
                Ok(())
            }
            HashResult::Missing => {
                entries.push((name, "missing".to_owned()));
                Ok(())
            }
        }
    };

    // App package.json (required)
    let app_pkg_path = app_dir.join("package.json");
    let Some(pkg_text) = read_bounded(&app_pkg_path, PACKAGE_JSON_CAP) else {
        return BoardSurfaceResult::Problem(BoardSurfaceProblem {
            problem: "launch-file-unreadable".to_owned(),
            file: rel_name(&real_root, &app_pkg_path),
        });
    };
    let app_pkg = parse_package_json(&pkg_text);
    if let Err(prob) = hash_file(&app_pkg_path, PACKAGE_JSON_CAP, false, &mut entries, &mut launch_files, &mut seen) {
        return BoardSurfaceResult::Problem(prob);
    }

    // Walk from app_dir up to real_root for lockfiles and RC/workspace files.
    let mut dirs_to_check: Vec<PathBuf> = Vec::new();
    let mut current = app_dir.clone();
    loop {
        dirs_to_check.push(current.clone());
        if current == real_root || !is_path_inside(&real_root, &current) {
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

    for dir in &dirs_to_check {
        if dir != &app_dir {
            let root_pkg = dir.join("package.json");
            match hash_bounded(&root_pkg, PACKAGE_JSON_CAP) {
                HashResult::Unreadable => {
                    return BoardSurfaceResult::Problem(BoardSurfaceProblem {
                        problem: "launch-file-unreadable".to_owned(),
                        file: rel_name(&real_root, &root_pkg),
                    });
                }
                HashResult::Hash(h) => entries.push((rel_name(&real_root, &root_pkg), h)),
                HashResult::Missing => {}
            }
        }
        for lock in LOCKFILES {
            let abs = dir.join(lock);
            match hash_bounded(&abs, LOCK_CAP) {
                HashResult::Unreadable => {
                    return BoardSurfaceResult::Problem(BoardSurfaceProblem {
                        problem: "launch-file-unreadable".to_owned(),
                        file: rel_name(&real_root, &abs),
                    });
                }
                HashResult::Hash(h) => entries.push((rel_name(&real_root, &abs), h)),
                HashResult::Missing => {}
            }
        }
        for rc in RC_FILES {
            let abs = dir.join(rc);
            if let Err(prob) = hash_file(&abs, RC_CAP, true, &mut entries, &mut launch_files, &mut seen) {
                return BoardSurfaceResult::Problem(prob);
            }
        }
    }

    // Board config files in app_dir (and workspaceRoot tsconfig/jsconfig when nested).
    for name in board_config_files(runtime) {
        let abs = app_dir.join(&name);
        if matches!(hash_bounded(&abs, RC_CAP), HashResult::Missing) {
            continue;
        }
        if let Err(prob) = hash_file(&abs, RC_CAP, true, &mut entries, &mut launch_files, &mut seen) {
            return BoardSurfaceResult::Problem(prob);
        }
    }
    if app_dir != real_root {
        for name in ["tsconfig.json", "jsconfig.json"] {
            let abs = real_root.join(name);
            if matches!(hash_bounded(&abs, RC_CAP), HashResult::Missing) {
                continue;
            }
            if let Err(prob) = hash_file(&abs, RC_CAP, true, &mut entries, &mut launch_files, &mut seen) {
                return BoardSurfaceResult::Problem(prob);
            }
        }
    }
    if runtime == DesignBoardRuntime::BundledVite {
        let chain = read_confined_tsconfig_chain(&real_root, &app_dir, |abs_path| {
            let rel = rel_name(&real_root, abs_path);
            if rel.is_empty() || rel.starts_with("..") {
                return false;
            }
            is_protected_credential_path(&rel, ProtectedPathFinalKind::File)
        });
        for cfg_abs in chain.config_files {
            if let Err(prob) = hash_file(&cfg_abs, RC_CAP, true, &mut entries, &mut launch_files, &mut seen) {
                return BoardSurfaceResult::Problem(prob);
            }
        }
    }

    entries.sort_by(|a, b| aiden_shared::js::locale_compare(&a.0, &b.0));

    let payload = match runtime {
        DesignBoardRuntime::BundledVite => {
            let mut map = serde_json::Map::new();
            map.insert("version".to_owned(), serde_json::json!(1));
            map.insert("kind".to_owned(), serde_json::json!("board"));
            map.insert("runtime".to_owned(), serde_json::json!("bundled-vite"));
            if let Some(ref lock_hash) = options.bundled_lock_hash
                && !lock_hash.is_empty()
            {
                map.insert("bundledLockHash".to_owned(), serde_json::json!(lock_hash));
            }
            map.insert("checkout".to_owned(), serde_json::json!(real_root.to_string_lossy()));
            map.insert("appRoot".to_owned(), serde_json::json!(app_root));
            map.insert("entries".to_owned(), serde_json::json!(entries));
            serde_json::Value::Object(map)
        }
        DesignBoardRuntime::AppVite => serde_json::json!({
            "version": 1,
            "kind": "board",
            "checkout": real_root.to_string_lossy(),
            "appRoot": app_root,
            "entries": entries,
        }),
    };

    let serialized = serde_json::to_string(&payload).unwrap_or_default();
    let fingerprint = sha256_hex(serialized.as_bytes());

    let Ok(app_info) = std::fs::symlink_metadata(&app_dir) else {
        return BoardSurfaceResult::Problem(BoardSurfaceProblem {
            problem: "launch-file-unreadable".to_owned(),
            file: app_root.to_owned(),
        });
    };

    let package_name = app_pkg
        .as_ref()
        .and_then(|pkg| pkg.get("name"))
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    BoardSurfaceResult::Ok(BoardSurfaceRead {
        fingerprint,
        launch_files: launch_files.into_iter().collect(),
        package_name,
        dirs: BoardSurfaceDirs { app: app_dir, ids: BoardSurfaceDirIds { app: folder_identity(&app_info) } },
    })
}
