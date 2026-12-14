//! Workspace external document resolver (`main/services/browser/external-document.ts`).

use std::path::{Component, Path, PathBuf};

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(c) => out.push(c),
        }
    }
    out
}

fn inside(root: &Path, candidate: &Path) -> bool {
    candidate == root || candidate.strip_prefix(root).is_ok()
}

/// Resolves a chat file link to the canonical path of an HTML or PDF document inside `folder_path`.
/// Follows symlinks and rejects anything escaping the workspace, non-HTML/PDF extensions, and dirs.
pub fn resolve_external_workspace_document(folder_path: &Path, supplied_path: &str) -> Result<PathBuf, String> {
    if supplied_path.is_empty() || supplied_path.contains('\0') {
        return Err("A document path is required.".to_owned());
    }
    let configured = if folder_path.is_absolute() {
        normalize_lexical(folder_path)
    } else {
        normalize_lexical(&std::env::current_dir().unwrap_or_default().join(folder_path))
    };
    let root = std::fs::canonicalize(&configured).map_err(|e| e.to_string())?;
    let supplied = Path::new(supplied_path);
    let lexical =
        if supplied.is_absolute() { normalize_lexical(supplied) } else { normalize_lexical(&root.join(supplied)) };
    let candidate = if supplied.is_absolute() && inside(&configured, &lexical) {
        match lexical.strip_prefix(&configured) {
            Ok(rel) => root.join(rel),
            Err(_) => lexical,
        }
    } else {
        lexical
    };
    if !inside(&root, &candidate) {
        return Err("Aiden can only open files inside this workspace.".to_owned());
    }
    let real = std::fs::canonicalize(&candidate).map_err(|_| "This file no longer exists.".to_owned())?;
    if !inside(&root, &real) {
        return Err("Aiden can only open files inside this workspace.".to_owned());
    }
    let ext = real.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).unwrap_or_default();
    if !matches!(ext.as_str(), "htm" | "html" | "pdf") {
        return Err("Only HTML and PDF files can open in the system browser.".to_owned());
    }
    let meta = std::fs::metadata(&real).map_err(|_| "This file no longer exists.".to_owned())?;
    if !meta.is_file() {
        return Err("Only files can open in the system browser.".to_owned());
    }
    Ok(real)
}
