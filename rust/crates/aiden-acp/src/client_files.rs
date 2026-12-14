//! ACP `fs/read_text_file` and `fs/write_text_file`, performed by Aiden (`main/services/acp/client-files.ts`).

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};

use aiden_tools::coding::{
    PROTECTED_AGENT_CONFIG_WRITE_MESSAGE, is_environment_secret_path, is_protected_agent_config_path,
};
use aiden_worktrees::file_io::{
    ManagedWorktreeFileIoCode, ManagedWorktreeRootIdentity, capture_managed_worktree_root_identity,
    create_confined_file,
};

use crate::errors::{AcpHarnessError, AcpHarnessErrorCode};

pub const MAX_CLIENT_READ_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_CLIENT_WRITE_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpRootIdentity {
    pub path: String,
    pub device: String,
    pub inode: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AcpRoot {
    Path(String),
    Identity(AcpRootIdentity),
}

impl From<String> for AcpRoot {
    fn from(path: String) -> Self {
        Self::Path(path)
    }
}

impl From<&str> for AcpRoot {
    fn from(path: &str) -> Self {
        Self::Path(path.to_owned())
    }
}

impl From<AcpRootIdentity> for AcpRoot {
    fn from(id: AcpRootIdentity) -> Self {
        Self::Identity(id)
    }
}

pub fn root_path(root: &AcpRoot) -> &str {
    match root {
        AcpRoot::Path(p) => p,
        AcpRoot::Identity(id) => &id.path,
    }
}

pub fn capture_root_identity(directory: impl AsRef<Path>) -> Result<AcpRootIdentity, AcpHarnessError> {
    let identity = capture_managed_worktree_root_identity(directory.as_ref())
        .map_err(|e| AcpHarnessError::new(AcpHarnessErrorCode::InvalidInput, e.to_string()))?;
    Ok(AcpRootIdentity {
        path: identity.path.to_string_lossy().into_owned(),
        device: identity.device,
        inode: identity.inode,
    })
}

pub type FileWriteCallback<'a> = &'a mut dyn FnMut(&str, Option<&str>, &str);

pub struct AcpClientFilePolicy<'a> {
    pub roots: &'a [AcpRoot],
    pub can_write: &'a mut dyn FnMut() -> bool,
    pub on_write: Option<FileWriteCallback<'a>>,
    pub before_create: Option<&'a mut dyn FnMut()>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadTextFileParams {
    pub path: String,
    pub line: Option<i64>,
    pub limit: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteTextFileParams {
    pub path: String,
    pub content: String,
}

#[cfg(unix)]
fn stat_dev_ino(meta: &std::fs::Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (meta.dev(), meta.ino())
}

#[cfg(not(unix))]
fn stat_dev_ino(_meta: &std::fs::Metadata) -> (u64, u64) {
    (0, 0)
}

fn verified_identity(root: &AcpRootIdentity) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(&root.path) else {
        return false;
    };
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return false;
    }
    let (dev, ino) = stat_dev_ino(&meta);
    dev.to_string() == root.device && ino.to_string() == root.inode
}

fn canonical_roots(roots: &[AcpRoot]) -> Vec<PathBuf> {
    let mut output = Vec::new();
    for root in roots {
        match root {
            AcpRoot::Identity(id) => {
                if verified_identity(id) {
                    output.push(PathBuf::from(&id.path));
                }
            }
            AcpRoot::Path(p) => {
                let path = Path::new(p);
                if !path.is_absolute() {
                    continue;
                }
                if let Ok(real) = std::fs::canonicalize(path) {
                    output.push(real);
                }
            }
        }
    }
    output
}

pub(crate) fn lexical_normalize(path: &Path) -> PathBuf {
    let mut stack: Vec<Component<'_>> = Vec::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(stack.last(), Some(Component::Normal(_))) {
                    stack.pop();
                } else if !matches!(stack.first(), Some(Component::RootDir | Component::Prefix(_))) {
                    stack.push(comp);
                }
            }
            other => stack.push(other),
        }
    }
    stack.into_iter().collect()
}

fn within(candidate: &Path, root: &Path) -> bool {
    candidate.strip_prefix(root).is_ok()
}

fn relative_slash(root: &Path, target: &Path) -> Option<String> {
    let rel = target.strip_prefix(root).ok()?;
    let parts: Vec<String> = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    Some(parts.join("/"))
}

/// `resolveConfinedPath`.
pub fn resolve_confined_path(requested: &str, roots: &[AcpRoot]) -> Result<PathBuf, AcpHarnessError> {
    if requested.is_empty() || requested.contains('\0') {
        return Err(AcpHarnessError::new(
            AcpHarnessErrorCode::InvalidInput,
            "The agent asked for an invalid file path.",
        ));
    }
    let req_path = Path::new(requested);
    if !req_path.is_absolute() {
        return Err(AcpHarnessError::new(AcpHarnessErrorCode::InvalidInput, "The agent must use absolute file paths."));
    }
    let allowed = canonical_roots(roots);
    if allowed.is_empty() {
        return Err(AcpHarnessError::new(
            AcpHarnessErrorCode::Unavailable,
            "This chat has no folder the agent can use.",
        ));
    }
    let normalized = lexical_normalize(req_path);
    let resolved = match std::fs::symlink_metadata(&normalized) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                std::fs::canonicalize(&normalized).map_err(|_| {
                    AcpHarnessError::new(AcpHarnessErrorCode::InvalidInput, "The file is a broken link.")
                })?
            } else {
                std::fs::canonicalize(&normalized)
                    .map_err(|e| AcpHarnessError::new(AcpHarnessErrorCode::InvalidInput, e.to_string()))?
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            let mut missing: Vec<std::ffi::OsString> = Vec::new();
            let mut ancestor = normalized.as_path();
            loop {
                let Some(file_name) = ancestor.file_name() else {
                    return Err(AcpHarnessError::new(
                        AcpHarnessErrorCode::InvalidInput,
                        "The file is outside this chat's folder.",
                    ));
                };
                missing.push(file_name.to_os_string());
                let Some(parent) = ancestor.parent() else {
                    return Err(AcpHarnessError::new(
                        AcpHarnessErrorCode::InvalidInput,
                        "The file is outside this chat's folder.",
                    ));
                };
                if parent == ancestor {
                    return Err(AcpHarnessError::new(
                        AcpHarnessErrorCode::InvalidInput,
                        "The file is outside this chat's folder.",
                    ));
                }
                ancestor = parent;
                match std::fs::canonicalize(ancestor) {
                    Ok(mut real) => {
                        for part in missing.into_iter().rev() {
                            real.push(part);
                        }
                        break real;
                    }
                    Err(inner) if inner.kind() == std::io::ErrorKind::NotFound => {
                        // A broken symlink ancestor gives NotFound from canonicalize but exists in lstat.
                        if std::fs::symlink_metadata(ancestor).is_ok() {
                            return Err(AcpHarnessError::new(
                                AcpHarnessErrorCode::InvalidInput,
                                "The file is a broken link.",
                            ));
                        }
                    }
                    Err(inner) => {
                        return Err(AcpHarnessError::new(AcpHarnessErrorCode::InvalidInput, inner.to_string()));
                    }
                }
            }
        }
        Err(err) => {
            return Err(AcpHarnessError::new(AcpHarnessErrorCode::InvalidInput, err.to_string()));
        }
    };

    if !allowed.iter().any(|root| within(&resolved, root)) {
        return Err(AcpHarnessError::new(AcpHarnessErrorCode::InvalidInput, "The file is outside this chat's folder."));
    }
    Ok(resolved)
}

fn reject_environment_secret(target: &Path, roots: &[AcpRoot]) -> Result<(), AcpHarnessError> {
    for root in canonical_roots(roots) {
        if let Some(rel) = relative_slash(&root, target)
            && is_environment_secret_path(&rel)
        {
            return Err(AcpHarnessError::new(
                AcpHarnessErrorCode::InvalidInput,
                "Reading .env files is disabled to keep workspace secrets out of model context.",
            ));
        }
    }
    Ok(())
}

fn assert_still_confined(
    requested: &str,
    roots: &[AcpRoot],
    opened: &std::fs::Metadata,
) -> Result<PathBuf, AcpHarnessError> {
    let verified = resolve_confined_path(requested, roots)?;
    let current = std::fs::symlink_metadata(&verified).map_err(|_| {
        AcpHarnessError::new(AcpHarnessErrorCode::InvalidInput, "The file changed while it was being opened.")
    })?;
    if current.file_type().is_symlink() || stat_dev_ino(opened) != stat_dev_ino(&current) {
        return Err(AcpHarnessError::new(
            AcpHarnessErrorCode::InvalidInput,
            "The file changed while it was being opened.",
        ));
    }
    Ok(verified)
}

#[cfg(unix)]
fn open_nofollow_read(target: &Path) -> Result<File, std::io::Error> {
    use rustix::fs::{Mode, OFlags, open};
    let fd = open(target, OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::empty())
        .map_err(std::io::Error::from)?;
    Ok(File::from(fd))
}

#[cfg(not(unix))]
fn open_nofollow_read(target: &Path) -> Result<File, std::io::Error> {
    File::open(target)
}

#[cfg(unix)]
fn open_nofollow_rdwr(target: &Path) -> Result<File, std::io::Error> {
    use rustix::fs::{Mode, OFlags, open};
    let fd =
        open(target, OFlags::RDWR | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty()).map_err(std::io::Error::from)?;
    Ok(File::from(fd))
}

#[cfg(not(unix))]
fn open_nofollow_rdwr(target: &Path) -> Result<File, std::io::Error> {
    std::fs::OpenOptions::new().read(true).write(true).open(target)
}

fn is_eloop(err: &std::io::Error) -> bool {
    #[cfg(unix)]
    {
        err.raw_os_error() == Some(rustix::io::Errno::LOOP.raw_os_error())
    }
    #[cfg(not(unix))]
    {
        drop(err);
        false
    }
}

fn create_anchored(target: &Path, content: &str, roots: &[AcpRoot]) -> Result<(), AcpHarnessError> {
    let mut identity: Option<AcpRootIdentity> = None;
    for root in roots {
        let candidate = match root {
            AcpRoot::Path(p) => capture_root_identity(p).ok(),
            AcpRoot::Identity(id) => Some(id.clone()),
        };
        if let Some(cand) = candidate
            && within(target, Path::new(&cand.path))
            && verified_identity(&cand)
        {
            identity = Some(cand);
            break;
        }
    }
    let Some(identity) = identity else {
        return Err(AcpHarnessError::new(AcpHarnessErrorCode::InvalidInput, "The file is outside this chat's folder."));
    };
    let Some(relative) = relative_slash(Path::new(&identity.path), target) else {
        return Err(AcpHarnessError::new(AcpHarnessErrorCode::InvalidInput, "The file is outside this chat's folder."));
    };
    if relative.is_empty() || relative.starts_with("..") {
        return Err(AcpHarnessError::new(AcpHarnessErrorCode::InvalidInput, "The file is outside this chat's folder."));
    }
    let wt_id = ManagedWorktreeRootIdentity {
        path: PathBuf::from(&identity.path),
        device: identity.device,
        inode: identity.inode,
    };
    create_confined_file(&wt_id, &relative, content.as_bytes()).map_err(|err| {
        if err.code == ManagedWorktreeFileIoCode::DestinationExists {
            AcpHarnessError::new(AcpHarnessErrorCode::InvalidInput, "The file changed while it was being created.")
        } else {
            AcpHarnessError::new(
                AcpHarnessErrorCode::InvalidInput,
                "The file could not be created safely in this chat's folder.",
            )
        }
    })?;
    Ok(())
}

/// `readClientTextFile`.
pub fn read_client_text_file(
    params: &ReadTextFileParams,
    policy: &AcpClientFilePolicy<'_>,
) -> Result<String, AcpHarnessError> {
    let target = resolve_confined_path(&params.path, policy.roots)?;
    reject_environment_secret(&target, policy.roots)?;
    let mut file = open_nofollow_read(&target).map_err(|err| {
        if is_eloop(&err) {
            AcpHarnessError::new(AcpHarnessErrorCode::InvalidInput, "The file changed while it was being opened.")
        } else {
            AcpHarnessError::new(AcpHarnessErrorCode::InvalidInput, err.to_string())
        }
    })?;
    let info = file.metadata().map_err(|e| AcpHarnessError::new(AcpHarnessErrorCode::InvalidInput, e.to_string()))?;
    if !info.is_file() {
        return Err(AcpHarnessError::new(AcpHarnessErrorCode::InvalidInput, "The path is not a file."));
    }
    if info.len() > MAX_CLIENT_READ_BYTES as u64 {
        return Err(AcpHarnessError::new(
            AcpHarnessErrorCode::InvalidInput,
            "The file is too large to read (8 MiB limit).",
        ));
    }
    let verified = assert_still_confined(&params.path, policy.roots, &info)?;
    reject_environment_secret(&verified, policy.roots)?;
    let mut text = String::new();
    file.read_to_string(&mut text)
        .map_err(|e| AcpHarnessError::new(AcpHarnessErrorCode::InvalidInput, e.to_string()))?;

    if params.line.is_none() && params.limit.is_none() {
        return Ok(text);
    }
    let lines: Vec<&str> = text.split('\n').collect();
    let start = (params.line.unwrap_or(1) - 1).max(0) as usize;
    let end = match params.limit {
        None => lines.len(),
        Some(limit) => start.saturating_add(limit.max(0) as usize).min(lines.len()),
    };
    let slice = if start >= lines.len() { &[][..] } else { &lines[start..end] };
    Ok(slice.join("\n"))
}

fn reject_protected_agent_config(candidates: &[&str]) -> Result<(), AcpHarnessError> {
    if candidates.iter().any(|c| is_protected_agent_config_path(c)) {
        return Err(AcpHarnessError::new(AcpHarnessErrorCode::InvalidInput, PROTECTED_AGENT_CONFIG_WRITE_MESSAGE));
    }
    Ok(())
}

/// `writeClientTextFile`.
pub fn write_client_text_file(
    params: &WriteTextFileParams,
    policy: &mut AcpClientFilePolicy<'_>,
) -> Result<(), AcpHarnessError> {
    if !(policy.can_write)() {
        return Err(AcpHarnessError::new(
            AcpHarnessErrorCode::Unavailable,
            "This chat's folder is read-only for the agent.",
        ));
    }
    if params.content.len() > MAX_CLIENT_WRITE_BYTES {
        return Err(AcpHarnessError::new(
            AcpHarnessErrorCode::InvalidInput,
            "The file is too large to write (8 MiB limit).",
        ));
    }
    let target = resolve_confined_path(&params.path, policy.roots)?;
    let target_str = target.to_string_lossy().into_owned();
    reject_protected_agent_config(&[&params.path, &target_str])?;

    let mut file = match open_nofollow_rdwr(&target) {
        Ok(f) => f,
        Err(err) if is_eloop(&err) => {
            return Err(AcpHarnessError::new(
                AcpHarnessErrorCode::InvalidInput,
                "The file changed while it was being opened.",
            ));
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            if !(policy.can_write)() {
                return Err(AcpHarnessError::new(
                    AcpHarnessErrorCode::Unavailable,
                    "This chat's folder is read-only for the agent.",
                ));
            }
            if let Some(hook) = policy.before_create.as_deref_mut() {
                hook();
            }
            create_anchored(&target, &params.content, policy.roots)?;
            if let Some(cb) = policy.on_write.as_deref_mut() {
                cb(&target_str, None, &params.content);
            }
            return Ok(());
        }
        Err(err) => {
            return Err(AcpHarnessError::new(AcpHarnessErrorCode::InvalidInput, err.to_string()));
        }
    };

    let info = file.metadata().map_err(|e| AcpHarnessError::new(AcpHarnessErrorCode::InvalidInput, e.to_string()))?;
    if !info.is_file() {
        return Err(AcpHarnessError::new(AcpHarnessErrorCode::InvalidInput, "The path is not a file."));
    }
    let verified = assert_still_confined(&params.path, policy.roots, &info)?;
    let verified_str = verified.to_string_lossy().into_owned();
    reject_protected_agent_config(&[&verified_str])?;
    let before = if info.len() <= MAX_CLIENT_READ_BYTES as u64 {
        let mut buf = String::new();
        file.read_to_string(&mut buf).ok().map(|_| buf)
    } else {
        None
    };
    if !(policy.can_write)() {
        return Err(AcpHarnessError::new(
            AcpHarnessErrorCode::Unavailable,
            "This chat's folder is read-only for the agent.",
        ));
    }
    file.set_len(0).map_err(|e| AcpHarnessError::new(AcpHarnessErrorCode::InvalidInput, e.to_string()))?;
    file.seek(SeekFrom::Start(0))
        .map_err(|e| AcpHarnessError::new(AcpHarnessErrorCode::InvalidInput, e.to_string()))?;
    file.write_all(params.content.as_bytes())
        .map_err(|e| AcpHarnessError::new(AcpHarnessErrorCode::InvalidInput, e.to_string()))?;
    if let Some(cb) = policy.on_write.as_deref_mut() {
        cb(&verified_str, before.as_deref(), &params.content);
    }
    Ok(())
}
