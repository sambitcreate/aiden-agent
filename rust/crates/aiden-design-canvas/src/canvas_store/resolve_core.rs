//! Maps an `aiden-design://` URL path onto a file under a granted workspace root
//! (`main/services/design-canvas/resolve-core.ts`).
//!
//! Lexical refusals run first without touching disk; containment is then decided on canonicalized
//! real paths so symlinks can never escape the workspace root or point to dotfiles / disallowed
//! file types.

use std::path::{Path, PathBuf};

pub use aiden_design_core::url::design_url;

/// Maximum file size served by `aiden-design://` (8 MiB).
pub const DESIGN_MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;

/// Result of resolving an `aiden-design://` URL path against a workspace root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesignResolveResult {
    /// Allowed regular file inside the workspace within [`DESIGN_MAX_FILE_BYTES`].
    Ok {
        /// Canonical absolute path on disk.
        absolute: PathBuf,
        /// Allow-listed MIME type.
        mime_type: &'static str,
        /// File size in bytes.
        size: u64,
    },
    /// Refused with HTTP status `403`, `404`, or `413`.
    Err {
        /// HTTP status code (`403`, `404`, or `413`).
        status: u16,
    },
}

fn posix_extname(name: &str) -> &str {
    let base = name.rsplit('/').next().unwrap_or(name);
    let Some(dot) = base.rfind('.') else {
        return "";
    };
    if dot == 0 { "" } else { &base[dot..] }
}

fn mime_type_for(name: &str) -> Option<&'static str> {
    let ext = posix_extname(name).to_ascii_lowercase();
    match ext.as_str() {
        ".html" | ".htm" => Some("text/html; charset=utf-8"),
        ".css" => Some("text/css; charset=utf-8"),
        ".js" | ".mjs" => Some("text/javascript; charset=utf-8"),
        ".json" => Some("application/json; charset=utf-8"),
        ".svg" => Some("image/svg+xml"),
        ".png" => Some("image/png"),
        ".jpg" | ".jpeg" => Some("image/jpeg"),
        ".gif" => Some("image/gif"),
        ".webp" => Some("image/webp"),
        ".woff" => Some("font/woff"),
        ".woff2" => Some("font/woff2"),
        ".txt" => Some("text/plain; charset=utf-8"),
        _ => None,
    }
}

fn decode_uri_component(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_digit(bytes[i + 1])?;
            let lo = hex_digit(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn hex_digit(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn decode_segments(url_path: &str) -> Option<Vec<String>> {
    let raw = url_path.strip_prefix('/').unwrap_or(url_path);
    if raw.is_empty() {
        return None;
    }
    let mut segments = Vec::new();
    for encoded in raw.split('/') {
        let segment = decode_uri_component(encoded)?;
        if segment.is_empty()
            || segment == "."
            || segment == ".."
            || segment.contains('/')
            || segment.contains('\\')
            || segment.contains('\0')
        {
            return None;
        }
        segments.push(segment);
    }
    Some(segments)
}

/// Checks whether `target` is strictly inside `root` (or equal when `allow_root` is true).
pub(crate) fn is_path_inside(root: &Path, target: &Path, allow_root: bool) -> bool {
    if !target.starts_with(root) {
        return false;
    }
    allow_root || target != root
}

/// Resolves a raw URL path (after the grant and before any `?` or `#`) under `workspace_root`.
pub fn resolve_design_file(workspace_root: &Path, url_path: &str) -> DesignResolveResult {
    let Some(segments) = decode_segments(url_path) else {
        return DesignResolveResult::Err { status: 404 };
    };
    if segments.iter().any(|s| s.starts_with('.')) {
        return DesignResolveResult::Err { status: 403 };
    }
    if let Some(name) = segments.last()
        && !posix_extname(name).is_empty()
        && mime_type_for(name).is_none()
    {
        return DesignResolveResult::Err { status: 403 };
    }

    let Ok(real_root) = std::fs::canonicalize(workspace_root) else {
        return DesignResolveResult::Err { status: 404 };
    };
    let mut joined = real_root.clone();
    for seg in &segments {
        joined.push(seg);
    }
    let Ok(real_target) = std::fs::canonicalize(&joined) else {
        return DesignResolveResult::Err { status: 404 };
    };
    if !is_path_inside(&real_root, &real_target, false) {
        return DesignResolveResult::Err { status: 404 };
    }

    let Ok(rel) = real_target.strip_prefix(&real_root) else {
        return DesignResolveResult::Err { status: 404 };
    };
    if rel.components().any(|c| c.as_os_str().to_string_lossy().starts_with('.')) {
        return DesignResolveResult::Err { status: 404 };
    }
    let Some(file_name) = real_target.file_name().map(|n| n.to_string_lossy()) else {
        return DesignResolveResult::Err { status: 404 };
    };
    let Some(mime_type) = mime_type_for(&file_name) else {
        return DesignResolveResult::Err { status: 404 };
    };

    let Ok(stat) = std::fs::metadata(&real_target) else {
        return DesignResolveResult::Err { status: 404 };
    };
    if !stat.is_file() {
        return DesignResolveResult::Err { status: 404 };
    }
    if stat.len() > DESIGN_MAX_FILE_BYTES {
        return DesignResolveResult::Err { status: 413 };
    }
    DesignResolveResult::Ok { absolute: real_target, mime_type, size: stat.len() }
}
