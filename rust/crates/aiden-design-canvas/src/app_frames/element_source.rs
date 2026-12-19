//! Resolving a page-reported source file in main
//! (`main/services/design-canvas/app-frames/element-source.ts`).

use std::io::Read;
use std::path::{Path, PathBuf};

use aiden_design_core::app_frame::is_app_source_path;
use aiden_design_core::inspect_values::DesignInspectSourceBase;
use aiden_design_core::schema::is_design_relative_path;
use aiden_tools::coding::is_environment_secret_path;
use aiden_tools::model_file_policy::{ProtectedPathFinalKind, is_protected_credential_path};

use crate::app_frames::support::BoxFuture;
use crate::app_server_b::mock_app::is_design_app_root;

/// S143's allowed source and style extensions, compared lower-cased.
pub const ELEMENT_SOURCE_EXTENSIONS: [&str; 13] =
    [".tsx", ".ts", ".jsx", ".js", ".mjs", ".cjs", ".vue", ".svelte", ".astro", ".html", ".css", ".scss", ".mdx"];

/// Maximum file size inspected (4 MiB).
pub const ELEMENT_SOURCE_MAX_BYTES: u64 = 4 * 1024 * 1024;
const MAX_LINE: i64 = 10_000_000;

/// Request to resolve a page-reported element source path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElementSourceRequest {
    /// App root (`.` or relative POSIX path).
    pub app_root: String,
    /// Page-reported source path.
    pub path: String,
    /// Optional 1-based line number.
    pub line: Option<i64>,
    /// Optional workspace base (only honored for design apps).
    pub base: Option<DesignInspectSourceBase>,
}

/// Verified workspace-relative source location.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedElementSource {
    /// Workspace-relative POSIX path.
    pub path: String,
    /// Optional verified 1-based line number within the file.
    pub line: Option<i64>,
}

/// Test-only hook invoked right before the single no-follow open.
pub type BeforeOpenHook = Box<dyn FnOnce() -> BoxFuture<'static, ()> + Send>;

fn segments_of(relative: &str) -> Vec<&str> {
    if relative == "." { Vec::new() } else { relative.split('/').collect() }
}

fn posix_extname_lower(path: &str) -> String {
    let base = path.rsplit('/').next().unwrap_or(path);
    match base.rfind('.') {
        Some(idx) if idx > 0 => base[idx..].to_ascii_lowercase(),
        _ => String::new(),
    }
}

fn line_count(bytes: &[u8]) -> i64 {
    let mut count = 0i64;
    for &b in bytes {
        if b == b'\n' {
            count += 1;
        }
    }
    if !bytes.is_empty() && bytes.last() != Some(&b'\n') { count + 1 } else { count }
}

fn opened_line_count_sync(expected: &Path) -> Option<i64> {
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);

    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // macOS O_NOFOLLOW_ANY (0x20000000) | O_NONBLOCK
        const O_NOFOLLOW_ANY: i32 = 0x2000_0000;
        let nonblock = rustix::fs::OFlags::NONBLOCK.bits() as i32;
        opts.custom_flags(O_NOFOLLOW_ANY | nonblock);
    }

    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let flags = (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32;
        opts.custom_flags(flags);
    }

    let mut file = opts.open(expected).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > ELEMENT_SOURCE_MAX_BYTES {
        return None;
    }

    #[cfg(target_os = "linux")]
    {
        use std::os::unix::io::AsRawFd;
        let fd_path = format!("/proc/self/fd/{}", file.as_raw_fd());
        let real = std::fs::canonicalize(fd_path).ok()?;
        if real != expected {
            return None;
        }
    }

    #[cfg(not(target_os = "linux"))]
    {
        let real = std::fs::canonicalize(expected).ok()?;
        if real != expected {
            return None;
        }
        let now = std::fs::symlink_metadata(expected).ok()?;
        if now.file_type().is_symlink() {
            return None;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if now.dev() != meta.dev() || now.ino() != meta.ino() {
                return None;
            }
        }
    }

    let max_read = meta.len().saturating_add(1);
    let mut buf = Vec::with_capacity(usize::try_from(max_read).unwrap_or(0));
    (&mut file).take(max_read).read_to_end(&mut buf).ok()?;
    if (buf.len() as u64) > meta.len() {
        return None;
    }
    Some(line_count(&buf))
}

/// Resolve a page-reported source to a verified workspace-relative `{ path, line? }`.
pub async fn resolve_element_source(
    workspace_root: &Path,
    request: &ElementSourceRequest,
    before_open: Option<BeforeOpenHook>,
) -> Option<ResolvedElementSource> {
    if !is_app_source_path(&request.path) {
        return None;
    }
    if request.app_root != "." && !is_design_relative_path(&request.app_root) {
        return None;
    }
    let ext = posix_extname_lower(&request.path);
    if !ELEMENT_SOURCE_EXTENSIONS.contains(&ext.as_str()) {
        return None;
    }
    let segments: Vec<&str> = if request.base == Some(DesignInspectSourceBase::Workspace) {
        segments_of(&request.path)
    } else {
        let mut combined = segments_of(&request.app_root);
        combined.extend(segments_of(&request.path));
        combined
    };
    if segments.is_empty()
        || segments.iter().any(|seg| seg.is_empty() || seg.starts_with('.') || seg.eq_ignore_ascii_case("node_modules"))
    {
        return None;
    }
    let relative = segments.join("/");
    if is_protected_credential_path(&relative, ProtectedPathFinalKind::File) || is_environment_secret_path(&relative) {
        return None;
    }

    let real_root = tokio::fs::canonicalize(workspace_root).await.ok()?;
    if request.base == Some(DesignInspectSourceBase::Workspace) {
        let root_for_check = real_root.clone();
        let app_root_for_check = request.app_root.clone();
        let is_design =
            tokio::task::spawn_blocking(move || is_design_app_root(&root_for_check, &app_root_for_check)).await.ok()?;
        if !is_design {
            return None;
        }
    }

    let mut expected: PathBuf = real_root;
    for seg in &segments {
        expected.push(seg);
    }

    if let Some(hook) = before_open {
        hook().await;
    }

    let count = tokio::task::spawn_blocking(move || opened_line_count_sync(&expected)).await.ok()??;
    let line = request.line.filter(|&l| l > 0 && l <= MAX_LINE && l <= count);
    Some(ResolvedElementSource { path: relative, line })
}
