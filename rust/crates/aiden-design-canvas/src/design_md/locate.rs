//! Where an app's `DESIGN.md` lives (R1) and which app roots a design turn describes (R2)
//! (`main/services/design-canvas/design-md/locate.ts`).

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::design_md::credential_paths::is_credential_target;
use crate::design_md::support::{
    AbortError, CancellationToken, CanvasConfig, WebAppDetection, described_roots, detect_web_app, hex_encode,
    is_path_inside, is_safe_workspace_relative_path, posix_basename, read_bounded, relative_posix,
    resolve_path_lexical,
};

/// Exact canonical filename for a design system document.
pub const DESIGN_MD_NAME: &str = "DESIGN.md";
const MAX_RESOLVED_ROOTS: usize = 8;
const PACKAGE_JSON_CAP: usize = 512 * 1024;
const PNPM_WORKSPACE_CAP: usize = 64 * 1024;

/// How a `DESIGN.md` file was located.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DesignMdSource {
    /// Explicit `.aiden/canvas.json` `apps[].designMd` override.
    Config,
    /// Directly inside the app root folder.
    App,
    /// In an ancestor folder between the app root and the workspace root.
    Ancestor,
    /// At the workspace root (`.`).
    Workspace,
}

/// Invalid lookup reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DesignMdInvalidReason {
    /// Target or folder resolves outside the workspace.
    #[serde(rename = "outside-workspace")]
    OutsideWorkspace,
    /// Unsafe path shape.
    #[serde(rename = "unsafe-path")]
    UnsafePath,
}

/// Nearest existing ancestor folder and next missing segment for a missing override path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverrideWait {
    /// Nearest existing workspace-relative folder.
    pub folder: String,
    /// Next path segment name that does not exist yet.
    pub name: String,
}

/// Result of [`locate_design_md`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocatedDesignMd {
    /// A valid `DESIGN.md` was found.
    Found {
        /// Workspace-relative POSIX path.
        path: String,
        /// Where it was found.
        source: DesignMdSource,
        /// Folders walked before the hit (nearest first; empty for config override).
        searched: Vec<String>,
        /// For symlinks inside the workspace, the real target workspace-relative path.
        target_file: Option<String>,
    },
    /// No `DESIGN.md` was found.
    Missing {
        /// Folders (or override path) checked.
        searched: Vec<String>,
        /// Nearest existing ancestor to wait on when an override's folder is missing.
        override_wait: Option<OverrideWait>,
    },
    /// Lookup path or symlink is invalid.
    Invalid {
        /// Refusal reason.
        reason: DesignMdInvalidReason,
    },
}

/// POSIX join for checked workspace-relative paths; root `.` adds nothing.
pub fn join_relative(folder: &str, name: &str) -> String {
    if folder == "." { name.to_owned() } else { format!("{folder}/{name}") }
}

fn parent_folder(folder: &str) -> &str {
    match folder.rfind('/') {
        None => ".",
        Some(idx) => &folder[..idx],
    }
}

/// The app root and each folder above it, up to and including `.`.
pub fn folders_up(app_root: &str) -> Vec<String> {
    let mut folders = vec![app_root.to_owned()];
    let mut folder = app_root;
    while folder != "." {
        folder = parent_folder(folder);
        folders.push(folder.to_owned());
    }
    folders
}

enum EntryCheck {
    File,
    Linked(PathBuf),
    Skip,
    Outside,
}

fn check_entry(real_root: &Path, full_path: &Path) -> EntryCheck {
    let Ok(info) = std::fs::symlink_metadata(full_path) else {
        return EntryCheck::Skip;
    };
    if info.is_file() {
        return EntryCheck::File;
    }
    if !info.file_type().is_symlink() {
        return EntryCheck::Skip;
    }
    let Ok(target) = std::fs::canonicalize(full_path) else {
        return EntryCheck::Skip;
    };
    if !is_path_inside(real_root, &target) {
        return EntryCheck::Outside;
    }
    if is_credential_target(real_root, &target) {
        return EntryCheck::Skip;
    }
    match std::fs::metadata(&target) {
        Ok(m) if m.is_file() => EntryCheck::Linked(target),
        _ => EntryCheck::Skip,
    }
}

enum FolderCheck {
    Real(PathBuf),
    Missing,
    Outside,
}

fn real_folder(real_root: &Path, folder: &str) -> FolderCheck {
    let joined = if folder == "." {
        real_root.to_path_buf()
    } else {
        let mut p = real_root.to_path_buf();
        for seg in folder.split('/') {
            p.push(seg);
        }
        p
    };
    let Ok(real) = std::fs::canonicalize(&joined) else {
        return FolderCheck::Missing;
    };
    if is_path_inside(real_root, &real) { FolderCheck::Real(real) } else { FolderCheck::Outside }
}

fn override_wait_for(real_root: &Path, override_path: &str) -> Option<OverrideWait> {
    let mut child = parent_folder(override_path);
    while child != "." {
        let folder = parent_folder(child);
        match real_folder(real_root, folder) {
            FolderCheck::Outside => return None,
            FolderCheck::Real(_) => {
                return Some(OverrideWait { folder: folder.to_owned(), name: posix_basename(child).to_owned() });
            }
            FolderCheck::Missing => {
                child = folder;
            }
        }
    }
    None
}

/// R1: Locate the `DESIGN.md` for `app_root`, workspace-relative and POSIX.
pub async fn locate_design_md(
    workspace_root: &Path,
    app_root: &str,
    config: Option<&CanvasConfig>,
    signal: Option<&CancellationToken>,
) -> Result<LocatedDesignMd, AbortError> {
    if !is_safe_workspace_relative_path(app_root, None) {
        return Ok(LocatedDesignMd::Invalid { reason: DesignMdInvalidReason::UnsafePath });
    }
    if signal.is_some_and(CancellationToken::is_aborted) {
        return Err(AbortError::new("The DESIGN.md lookup was cancelled."));
    }
    let ws = workspace_root.to_path_buf();
    let app = app_root.to_owned();
    let override_path = config
        .and_then(|c| c.apps.iter().find(|entry| entry.root == app_root && entry.design_md.is_some()))
        .and_then(|entry| entry.design_md.clone());
    let sig = signal.cloned();
    tokio::task::spawn_blocking(move || locate_design_md_sync(&ws, &app, override_path.as_deref(), sig.as_ref()))
        .await
        .map_err(|_| AbortError::new("The DESIGN.md lookup failed."))?
}

fn locate_design_md_sync(
    workspace_root: &Path,
    app_root: &str,
    override_path: Option<&str>,
    signal: Option<&CancellationToken>,
) -> Result<LocatedDesignMd, AbortError> {
    if signal.is_some_and(CancellationToken::is_aborted) {
        return Err(AbortError::new("The DESIGN.md lookup was cancelled."));
    }
    let Ok(real_root) = std::fs::canonicalize(workspace_root) else {
        return Ok(LocatedDesignMd::Missing { searched: Vec::new(), override_wait: None });
    };

    if let Some(ov) = override_path {
        if !is_safe_workspace_relative_path(ov, Some(".md")) {
            return Ok(LocatedDesignMd::Invalid { reason: DesignMdInvalidReason::UnsafePath });
        }
        let folder_check = real_folder(&real_root, parent_folder(ov));
        let folder_path = match folder_check {
            FolderCheck::Outside => {
                return Ok(LocatedDesignMd::Invalid { reason: DesignMdInvalidReason::OutsideWorkspace });
            }
            FolderCheck::Real(p) => Some(p),
            FolderCheck::Missing => None,
        };
        let check = match folder_path {
            Some(ref dir) => check_entry(&real_root, &dir.join(posix_basename(ov))),
            None => EntryCheck::Skip,
        };
        match check {
            EntryCheck::Outside => {
                return Ok(LocatedDesignMd::Invalid { reason: DesignMdInvalidReason::OutsideWorkspace });
            }
            EntryCheck::File => {
                return Ok(LocatedDesignMd::Found {
                    path: ov.to_owned(),
                    source: DesignMdSource::Config,
                    searched: Vec::new(),
                    target_file: None,
                });
            }
            EntryCheck::Linked(target) => {
                return Ok(LocatedDesignMd::Found {
                    path: ov.to_owned(),
                    source: DesignMdSource::Config,
                    searched: Vec::new(),
                    target_file: relative_posix(&real_root, &target),
                });
            }
            EntryCheck::Skip => {
                let wait = if folder_path.is_none() { override_wait_for(&real_root, ov) } else { None };
                return Ok(LocatedDesignMd::Missing { searched: vec![ov.to_owned()], override_wait: wait });
            }
        }
    }

    let mut searched = Vec::new();
    for folder in folders_up(app_root) {
        if signal.is_some_and(CancellationToken::is_aborted) {
            return Err(AbortError::new("The DESIGN.md lookup was cancelled."));
        }
        if !is_safe_workspace_relative_path(&folder, None) {
            return Ok(LocatedDesignMd::Invalid { reason: DesignMdInvalidReason::UnsafePath });
        }
        searched.push(folder.clone());
        let real = match real_folder(&real_root, &folder) {
            FolderCheck::Outside => {
                return Ok(LocatedDesignMd::Invalid { reason: DesignMdInvalidReason::OutsideWorkspace });
            }
            FolderCheck::Missing => continue,
            FolderCheck::Real(p) => p,
        };
        let Ok(entries) = std::fs::read_dir(&real) else { continue };
        let has_exact_name = entries.flatten().any(|e| e.file_name().to_str() == Some(DESIGN_MD_NAME));
        if !has_exact_name {
            continue;
        }
        let check = check_entry(&real_root, &real.join(DESIGN_MD_NAME));
        match check {
            EntryCheck::Outside => {
                return Ok(LocatedDesignMd::Invalid { reason: DesignMdInvalidReason::OutsideWorkspace });
            }
            EntryCheck::Skip => continue,
            EntryCheck::File | EntryCheck::Linked(_) => {
                let source = if folder == "." {
                    DesignMdSource::Workspace
                } else if folder == app_root {
                    DesignMdSource::App
                } else {
                    DesignMdSource::Ancestor
                };
                let target_file = match check {
                    EntryCheck::Linked(target) => relative_posix(&real_root, &target),
                    _ => None,
                };
                let prior_searched = searched[..searched.len().saturating_sub(1)].to_vec();
                return Ok(LocatedDesignMd::Found {
                    path: join_relative(&folder, DESIGN_MD_NAME),
                    source,
                    searched: prior_searched,
                    target_file,
                });
            }
        }
    }

    Ok(LocatedDesignMd::Missing { searched, override_wait: None })
}

/// Described app roots result (`{ roots, more }`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignAppRootsResult {
    /// Safe workspace-relative app roots (at most 8).
    pub roots: Vec<String>,
    /// Number of dropped unsafe or overflow roots.
    pub more: usize,
}

/// Async web-app detection callback.
pub type DetectWebAppFn = Arc<dyn Fn(PathBuf) -> Pin<Box<dyn Future<Output = WebAppDetection> + Send>> + Send + Sync>;

/// Async callback resolving described app roots for a workspace (`DesignAppRoots`).
pub type DesignAppRootsFn = Arc<
    dyn Fn(
            PathBuf,
            Option<CanvasConfig>,
            Option<CancellationToken>,
        ) -> Pin<Box<dyn Future<Output = Result<DesignAppRootsResult, AbortError>> + Send>>
        + Send
        + Sync,
>;

fn manifest_key(workspace_root: &Path) -> String {
    let mut hash = Sha256::new();
    for (name, cap) in [("package.json", PACKAGE_JSON_CAP), ("pnpm-workspace.yaml", PNPM_WORKSPACE_CAP)] {
        match read_bounded(&workspace_root.join(name), cap) {
            None => hash.update(b"\0missing\0"),
            Some(text) => {
                hash.update(format!("{}:{text}", text.len()).as_bytes());
            }
        }
    }
    hex_encode(&hash.finalize())
}

/// Cached per-workspace app root resolver (`CachedDesignAppRoots`).
#[derive(Clone)]
pub struct CachedDesignAppRoots {
    detect: DetectWebAppFn,
    cache: Arc<Mutex<IndexMap<PathBuf, (String, WebAppDetection)>>>,
}

impl CachedDesignAppRoots {
    /// Create a new cached resolver using the default or injected web-app detector.
    pub fn new(detect: Option<DetectWebAppFn>) -> Self {
        let detect = detect.unwrap_or_else(|| {
            Arc::new(|root| {
                Box::pin(
                    async move { tokio::task::spawn_blocking(move || detect_web_app(&root)).await.unwrap_or_default() },
                )
            })
        });
        Self { detect, cache: Arc::new(Mutex::new(IndexMap::new())) }
    }

    /// Resolve the described app roots for `workspace_root`, caching detection by root manifests.
    pub async fn resolve(
        &self,
        workspace_root: &Path,
        config: Option<&CanvasConfig>,
        signal: Option<&CancellationToken>,
    ) -> Result<DesignAppRootsResult, AbortError> {
        if signal.is_some_and(CancellationToken::is_aborted) {
            return Err(AbortError::new("The DESIGN.md lookup was cancelled."));
        }
        let root = resolve_path_lexical(workspace_root);
        let key_root = root.clone();
        let key = tokio::task::spawn_blocking(move || manifest_key(&key_root))
            .await
            .map_err(|_| AbortError::new("The DESIGN.md lookup failed."))?;
        let cached =
            self.cache.lock().ok().and_then(|map| map.get(&root).filter(|(k, _)| k == &key).map(|(_, d)| d.clone()));
        let detection = if let Some(d) = cached {
            d
        } else {
            if signal.is_some_and(CancellationToken::is_aborted) {
                return Err(AbortError::new("The DESIGN.md lookup was cancelled."));
            }
            let fresh = (self.detect)(root.clone()).await;
            if let Ok(mut map) = self.cache.lock() {
                map.shift_remove(&root);
                map.insert(root, (key, fresh.clone()));
                while map.len() > 16 {
                    map.shift_remove_index(0);
                }
            }
            fresh
        };
        let all = described_roots(config, &detection);
        let safe: Vec<String> =
            all.iter().filter(|candidate| is_safe_workspace_relative_path(candidate, None)).cloned().collect();
        let roots: Vec<String> = safe.into_iter().take(MAX_RESOLVED_ROOTS).collect();
        let more = all.len().saturating_sub(roots.len());
        Ok(DesignAppRootsResult { roots, more })
    }

    /// Drop cached detection for `workspace_root` (e.g. after scaffolding a design app).
    pub fn invalidate(&self, workspace_root: &Path) {
        let root = resolve_path_lexical(workspace_root);
        if let Ok(mut map) = self.cache.lock() {
            map.shift_remove(&root);
            map.shift_remove(workspace_root);
        }
    }

    /// Convert into a [`DesignAppRootsFn`] callback.
    pub fn into_fn(self) -> DesignAppRootsFn {
        Arc::new(move |ws, cfg, sig| {
            let this = self.clone();
            Box::pin(async move { this.resolve(&ws, cfg.as_ref(), sig.as_ref()).await })
        })
    }
}

/// Construct a [`CachedDesignAppRoots`] instance (`createDesignAppRoots`).
pub fn create_design_app_roots(detect: Option<DetectWebAppFn>) -> CachedDesignAppRoots {
    CachedDesignAppRoots::new(detect)
}
