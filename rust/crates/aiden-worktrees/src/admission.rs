//! Managed-worktree admission (`main/services/managed-worktree-admission.ts`).
//!
//! Revalidate an Aiden-owned checkout before granting any persisted workspace capability. Legacy
//! markerless records and external replacements fail closed.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_core::{Clock, EnvSnapshot, SystemClock};
use aiden_git::GitService;
use aiden_git::env::{Environment, git_environment};
use aiden_git::executable::{APPLE_SHIM, COMMAND_LINE_TOOLS_GIT, GIT_UNAVAILABLE, SystemDeps};
use aiden_git::runner::{ProcessEnd, ProcessLimits, run_process};
use aiden_git::{ExecPlatform, resolve_git_executable};
use thiserror::Error;

/// The exact message every refused admission carries.
pub const UNAVAILABLE: &str = "The managed worktree is no longer available to Aiden.";

/// A persisted managed-worktree ownership record (TS `Workspace["managedWorktree"]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedWorktree {
    /// The source repository.
    pub repository_path: PathBuf,
    /// The checkout root.
    pub worktree_path: PathBuf,
    /// The branch the worktree was created on.
    pub branch: String,
    /// The administrative directory (`<common-dir>/worktrees/<name>`).
    pub worktree_git_dir: PathBuf,
    /// Durable ownership token (`aiden-owner`).
    pub ownership_token: String,
    /// Device id captured at creation.
    pub worktree_device: i64,
    /// Inode captured at creation.
    pub worktree_inode: i64,
    /// The commit the worktree started at.
    pub created_from_head: String,
}

/// Admission refused.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
#[error("{0}")]
pub struct AdmissionError(pub String);

impl AdmissionError {
    fn unavailable() -> Self {
        Self(UNAVAILABLE.to_owned())
    }
}

/// `relativeInside(root, candidate)`: the relative path, or `None` when `candidate` escapes.
fn relative_inside(root: &Path, candidate: &Path) -> Option<PathBuf> {
    let root = normalize(root);
    let candidate = normalize(candidate);
    let relative = candidate.strip_prefix(&root).ok()?;
    Some(relative.to_path_buf())
}

/// `path.resolve`: absolute, lexically normalized.
fn normalize(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map(|cwd| cwd.join(path)).unwrap_or_else(|_| path.to_path_buf())
    };
    let mut result = PathBuf::new();
    for component in absolute.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                result.pop();
            }
            other => result.push(other.as_os_str()),
        }
    }
    result
}

/// `assertManagedWorktreeAdmission`: verifies the marker, the registration, the nested workspace
/// scope, and the canonical (realpath) relationship.
///
/// `verify` is TS `ManagedWorktreeVerifier`; `deletion_pending` is
/// `ManagedWorktreeDeletionPendingVerifier`.
pub fn assert_managed_worktree_admission(
    folder_path: Option<&Path>,
    managed: Option<&ManagedWorktree>,
    verify: &mut dyn FnMut(&ManagedWorktree) -> Result<bool, String>,
    deletion_pending: &mut dyn FnMut(&ManagedWorktree) -> Result<bool, String>,
) -> Result<(), AdmissionError> {
    let Some(managed) = managed else {
        return Ok(());
    };
    let Some(folder_path) = folder_path else {
        return Err(AdmissionError::unavailable());
    };
    if folder_path.as_os_str().is_empty()
        || managed.worktree_git_dir.as_os_str().is_empty()
        || managed.ownership_token.is_empty()
        || !is_safe_integer(managed.worktree_device)
        || !is_safe_integer(managed.worktree_inode)
        || !folder_path.is_absolute()
        || !managed.repository_path.is_absolute()
        || !managed.worktree_path.is_absolute()
        || !managed.worktree_git_dir.is_absolute()
    {
        return Err(AdmissionError::unavailable());
    }
    let Some(relative_workspace) = relative_inside(&managed.worktree_path, folder_path) else {
        return Err(AdmissionError::unavailable());
    };

    match deletion_pending(managed) {
        Ok(true) | Err(_) => return Err(AdmissionError::unavailable()),
        Ok(false) => {}
    }

    match verify(managed) {
        Ok(true) => {}
        Ok(false) | Err(_) => return Err(AdmissionError::unavailable()),
    }

    let canonical_worktree =
        std::fs::canonicalize(&managed.worktree_path).map_err(|_| AdmissionError::unavailable())?;
    let canonical_workspace = std::fs::canonicalize(folder_path).map_err(|_| AdmissionError::unavailable())?;
    if canonical_workspace != canonical_worktree.join(&relative_workspace) {
        return Err(AdmissionError::unavailable());
    }
    let metadata = std::fs::metadata(&canonical_workspace).map_err(|_| AdmissionError::unavailable())?;
    if !metadata.is_dir() {
        return Err(AdmissionError::unavailable());
    }
    Ok(())
}

/// TS `WORKTREE_OWNER_MARKER`.
pub const WORKTREE_OWNER_MARKER: &str = "aiden-owner";

/// The message Git-backed admission fails with when the source is no longer a repository
/// (`requireRepository`).
pub const NOT_A_REPOSITORY: &str = "This workspace is not a Git repository.";

/// `Number.MAX_SAFE_INTEGER`.
const MAX_SAFE_INTEGER: i64 = (1 << 53) - 1;

fn is_safe_integer(value: i64) -> bool {
    (-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER).contains(&value)
}

/// `WORKTREE_OWNER_TOKEN`: a lowercase v4 UUID.
fn is_owner_token(token: &str) -> bool {
    let bytes = token.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (index, byte) in bytes.iter().enumerate() {
        if matches!(index, 8 | 13 | 18 | 23) {
            if *byte != b'-' {
                return false;
            }
        } else if !(byte.is_ascii_digit() || (b'a'..=b'f').contains(byte)) {
            return false;
        }
    }
    bytes[14] == b'4' && matches!(bytes[19], b'8' | b'9' | b'a' | b'b')
}

/// `path.resolve(base, candidate)`: absolute and lexically normalized.
fn resolve_from(base: &Path, candidate: &Path) -> PathBuf {
    if candidate.is_absolute() { normalize(candidate) } else { normalize(&base.join(candidate)) }
}

/// A file's `lstat` (or `stat`) metadata as the TS signatures print it.
#[cfg(unix)]
fn stat_signature(metadata: &std::fs::Metadata) -> String {
    use std::os::unix::fs::MetadataExt;
    let mtime_ns = i128::from(metadata.mtime()) * 1_000_000_000 + i128::from(metadata.mtime_nsec());
    let ctime_ns = i128::from(metadata.ctime()) * 1_000_000_000 + i128::from(metadata.ctime_nsec());
    format!("{}:{}:{}:{}:{}:{}", metadata.dev(), metadata.ino(), metadata.mode(), metadata.size(), mtime_ns, ctime_ns)
}

#[cfg(unix)]
fn dev_ino(metadata: &std::fs::Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (metadata.dev(), metadata.ino())
}

#[cfg(not(unix))]
fn dev_ino(_metadata: &std::fs::Metadata) -> (u64, u64) {
    (0, 0)
}

#[cfg(not(unix))]
fn stat_signature(metadata: &std::fs::Metadata) -> String {
    format!("{}", metadata.len())
}

/// Why a no-follow read failed (`{ ok: false, code }`).
enum BoundedRead {
    Ok(String),
    /// The file is missing (`ENOENT`).
    Missing,
    /// Any other refusal (symlink, not a regular file, empty, too large, short read, error).
    Refused,
}

/// Open `path` without following a final symlink and without blocking on a FIFO.
#[cfg(unix)]
fn open_no_follow(path: &Path) -> std::io::Result<std::fs::File> {
    use rustix::fs::{Mode, OFlags};
    let fd =
        rustix::fs::open(path, OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::empty())
            .map_err(std::io::Error::from)?;
    Ok(std::fs::File::from(fd))
}

#[cfg(not(unix))]
fn open_no_follow(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::File::open(path)
}

/// `readBoundedNoFollowFile(filePath, maxBytes)`.
fn read_bounded_no_follow(path: &Path, max_bytes: u64) -> BoundedRead {
    use std::io::Read;
    let mut file = match open_no_follow(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return BoundedRead::Missing,
        Err(_) => return BoundedRead::Refused,
    };
    let Ok(metadata) = file.metadata() else { return BoundedRead::Refused };
    if !metadata.is_file() || metadata.len() == 0 || metadata.len() > max_bytes {
        return BoundedRead::Refused;
    }
    let mut buffer = Vec::new();
    if (&mut file).take(metadata.len() + 1).read_to_end(&mut buffer).is_err()
        || u64::try_from(buffer.len()).ok() != Some(metadata.len())
    {
        return BoundedRead::Refused;
    }
    BoundedRead::Ok(String::from_utf8_lossy(&buffer).into_owned())
}

/// `repositorySignature(paths)`: directories by identity, everything else by content metadata;
/// a symlink anywhere refuses the proof.
fn repository_signature(paths: &[PathBuf]) -> Option<String> {
    let mut parts = Vec::with_capacity(paths.len());
    for path in paths {
        match std::fs::symlink_metadata(path) {
            Ok(metadata) if metadata.file_type().is_symlink() => return None,
            Ok(metadata) if metadata.is_dir() => {
                let real = std::fs::canonicalize(path).ok()?;
                #[cfg(unix)]
                let mode = {
                    use std::os::unix::fs::MetadataExt;
                    metadata.mode()
                };
                #[cfg(not(unix))]
                let mode = 0;
                let (dev, ino) = dev_ino(&metadata);
                parts.push(format!("{}:{dev}:{ino}:{mode}", real.display()));
            }
            Ok(metadata) => parts.push(stat_signature(&metadata)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => parts.push("missing".to_owned()),
            Err(_) => return None,
        }
    }
    Some(parts.join("|"))
}

/// A resolved executable and the signature of every hop that routes to it.
#[derive(Debug, Clone)]
struct ExecutableChain {
    real: PathBuf,
    real_metadata: std::fs::Metadata,
    signature: String,
}

/// `signExecutablePathChain(candidate)`.
fn sign_executable_path_chain(candidate: &Path) -> Option<ExecutableChain> {
    const MAX_SYMLINK_HOPS: usize = 40;
    let mut hops = Vec::new();
    let mut current = candidate.to_path_buf();
    for hop in 0..=MAX_SYMLINK_HOPS {
        let metadata = std::fs::symlink_metadata(&current).ok()?;
        if metadata.is_dir() {
            return None;
        }
        if metadata.file_type().is_symlink() {
            if hop == MAX_SYMLINK_HOPS {
                return None;
            }
            let target = std::fs::read_link(&current).ok()?;
            hops.push(format!("link:{}:{}->{}", current.display(), stat_signature(&metadata), target.display()));
            current = resolve_from(current.parent().unwrap_or(Path::new("/")), &target);
            continue;
        }
        if !metadata.is_file() {
            return None;
        }
        hops.push(format!("file:{}:{}", current.display(), stat_signature(&metadata)));
        break;
    }
    #[cfg(unix)]
    rustix::fs::access(candidate, rustix::fs::Access::EXEC_OK).ok()?;
    let real = std::fs::canonicalize(candidate).ok()?;
    let real_metadata = std::fs::metadata(&real).ok()?;
    if !real_metadata.is_file() {
        return None;
    }
    hops.push(format!("real:{}:{}", real.display(), stat_signature(&real_metadata)));
    Some(ExecutableChain { real, real_metadata, signature: hops.join("|") })
}

/// `signOptionalRoutingPath(filePath)`.
fn sign_optional_routing_path(path: &Path) -> Option<String> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            let target = std::fs::read_link(path).ok()?;
            Some(format!("link:{}:{}->{}", path.display(), stat_signature(&metadata), target.display()))
        }
        Ok(metadata) if metadata.is_file() => Some(format!("file:{}:{}", path.display(), stat_signature(&metadata))),
        Ok(metadata) if metadata.is_dir() => Some(format!("dir:{}:{}", path.display(), stat_signature(&metadata))),
        Ok(_) => None,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some(format!("missing:{}", path.display())),
        Err(_) => None,
    }
}

/// `signDarwinShimRouting(env)`: the files `xcode-select` routes Apple's `/usr/bin/git` through.
fn sign_darwin_shim_routing(env: &Environment) -> Option<String> {
    let mut routing: Vec<PathBuf> = [
        "/var/db/xcode_select_link",
        "/usr/share/xcode-select/xcode_dir_path",
        "/Applications/Xcode.app/Contents/Developer/usr/bin/git",
        COMMAND_LINE_TOOLS_GIT,
    ]
    .iter()
    .map(PathBuf::from)
    .collect();
    if let Some(developer_dir) = env.get("DEVELOPER_DIR").filter(|dir| dir.starts_with('/')) {
        routing.push(Path::new(developer_dir).join("usr/bin/git"));
    }
    let entries: Option<Vec<String>> = routing.iter().map(|path| sign_optional_routing_path(path)).collect();
    Some(format!("darwin-routing[{}]", entries?.join(",")))
}

/// `isTrustedDirectGitInstallPath(realPath)`: only OS-managed Git installs may carry a 0-spawn
/// proof.
fn is_trusted_direct_git_install_path(real: &Path) -> bool {
    let Some(text) = real.to_str() else { return false };
    if cfg!(target_os = "macos") {
        if text == COMMAND_LINE_TOOLS_GIT {
            return true;
        }
        let Some(rest) = text.strip_prefix("/Applications/Xcode") else { return false };
        let Some((name, tail)) = rest.split_once(".app/") else { return false };
        return !name.contains('/') && tail == "Contents/Developer/usr/bin/git";
    }
    if cfg!(target_os = "linux") {
        return text == "/usr/bin/git";
    }
    false
}

/// `isRootOwnedNonWritableChain(targetPath)`.
#[cfg(unix)]
fn is_root_owned_non_writable_chain(target: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    if !target.is_absolute() {
        return false;
    }
    for current in target.ancestors() {
        let Ok(metadata) = std::fs::symlink_metadata(current) else { return false };
        if metadata.file_type().is_symlink() || metadata.uid() != 0 || metadata.mode() & 0o022 != 0 {
            return false;
        }
    }
    true
}

#[cfg(not(unix))]
fn is_root_owned_non_writable_chain(_target: &Path) -> bool {
    false
}

/// `isNativeExecutableBinary(realPath)`: a Mach-O (macOS) or ELF (Linux) file, never a script.
fn is_native_executable_binary(real: &Path) -> bool {
    use std::io::Read;
    if !cfg!(any(target_os = "macos", target_os = "linux")) {
        return false;
    }
    let Ok(mut file) = open_no_follow(real) else { return false };
    let Ok(metadata) = file.metadata() else { return false };
    if !metadata.is_file() || metadata.len() < 64 {
        return false;
    }
    let mut header = [0_u8; 8];
    if file.read_exact(&mut header).is_err() {
        return false;
    }
    if cfg!(target_os = "macos") {
        let magic = u32::from_be_bytes([header[0], header[1], header[2], header[3]]);
        if matches!(magic, 0xfeed_face | 0xcefa_edfe | 0xfeed_facf | 0xcffa_edfe) {
            return true;
        }
        if matches!(magic, 0xcafe_babe | 0xcafe_babf) {
            let count = u32::from_be_bytes([header[4], header[5], header[6], header[7]]);
            return (1..=32).contains(&count);
        }
        if matches!(magic, 0xbeba_feca | 0xbfba_feca) {
            let count = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
            return (1..=32).contains(&count);
        }
        return false;
    }
    header[..4] == [0x7f, b'E', b'L', b'F'] && matches!(header[4], 1 | 2) && matches!(header[5], 1 | 2)
}

/// `sha256BoundedNoFollowFile(filePath, maxBytes)`.
fn sha256_bounded_no_follow(path: &Path, max_bytes: u64) -> Option<String> {
    use sha2::Digest;
    use std::io::Read;
    let mut file = open_no_follow(path).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() == 0 || metadata.len() > max_bytes {
        return None;
    }
    let mut bytes = Vec::new();
    (&mut file).take(metadata.len() + 1).read_to_end(&mut bytes).ok()?;
    if u64::try_from(bytes.len()).ok() != Some(metadata.len()) {
        return None;
    }
    Some(sha2::Sha256::digest(&bytes).iter().map(|byte| format!("{byte:02x}")).collect())
}

/// `MAX_DIRECT_GIT_BINARY_HASH_BYTES`.
const MAX_DIRECT_GIT_BINARY_HASH_BYTES: u64 = 64 * 1024 * 1024;

/// Whether a `[include]` / `[includeIf]` section starts on any line
/// (`/^﻿?\s*\[\s*include(?:if)?(?:\s|"|\])/im`).
fn has_include_directive(text: &str) -> bool {
    text.lines().any(|line| {
        let line = line.strip_prefix('\u{feff}').unwrap_or(line).trim_start();
        let Some(rest) = line.strip_prefix('[') else { return false };
        let rest = rest.trim_start().to_ascii_lowercase();
        let Some(rest) = rest.strip_prefix("include") else { return false };
        let rest = rest.strip_prefix("if").unwrap_or(rest);
        // A line end is whitespace to the multiline regex.
        rest.is_empty() || rest.starts_with(|c: char| c.is_whitespace() || c == '"' || c == ']')
    })
}

/// Git's verified routing and include-free config proof for one canonical repository root
/// (`VerifiedRepoIdentityProof`).
#[derive(Debug, Clone)]
struct VerifiedRepoIdentityProof {
    common_dir: PathBuf,
    identity_paths: Vec<PathBuf>,
    system_config_key: String,
    system_config_paths: Vec<PathBuf>,
    resolved_executable: PathBuf,
    via_darwin_shim: bool,
    exec_signature: String,
    paths: Vec<PathBuf>,
    signature: String,
}

/// `rootReadIdentity(cwd)`.
struct RootReadIdentity {
    paths: Vec<PathBuf>,
    config_files: Vec<PathBuf>,
    common_dir: PathBuf,
}

/// The repository Git reported for a folder (`GitRepository`).
#[derive(Debug, Clone)]
struct GitRepository {
    cwd: PathBuf,
    top_level: PathBuf,
    common_dir: PathBuf,
}

/// One `git worktree list --porcelain -z` record (`GitWorktree`).
#[derive(Debug, Clone)]
struct GitWorktree {
    path: PathBuf,
    branch: Option<String>,
}

/// `parseGitWorktrees(raw)`.
fn parse_git_worktrees(raw: &str) -> Vec<GitWorktree> {
    let mut worktrees = Vec::new();
    let mut path: Option<String> = None;
    let mut head: Option<String> = None;
    let mut branch: Option<String> = None;
    let mut finish = |path: &mut Option<String>, head: &mut Option<String>, branch: &mut Option<String>| {
        if let (Some(p), Some(_)) = (path.take(), head.take()) {
            worktrees.push(GitWorktree { path: PathBuf::from(p), branch: branch.take() });
        }
        *path = None;
        *head = None;
        *branch = None;
    };
    for record in raw.split('\0') {
        if record.is_empty() {
            finish(&mut path, &mut head, &mut branch);
            continue;
        }
        let (key, value) = record.split_once(' ').unwrap_or((record, ""));
        match key {
            "worktree" => path = Some(value.to_owned()),
            "HEAD" => head = Some(value.to_owned()),
            "branch" => branch = Some(value.strip_prefix("refs/heads/").unwrap_or(value).to_owned()),
            _ => {}
        }
    }
    finish(&mut path, &mut head, &mut branch);
    worktrees
}

/// How the 0-spawn proof answered: a verdict, or "ask Git" (`"fallback"`).
enum PureFs {
    Verdict(bool),
    Fallback,
}

/// The environment provider: TS reads `process.env` on every Git command.
pub type EnvProvider = Arc<dyn Fn() -> EnvSnapshot + Send + Sync>;

/// `GitService.managedWorktreeUsable` as a standalone verifier.
///
/// Capability admission is deliberately strict: no legacy inference, moved checkout, or branch
/// drift may inherit a persisted workspace's authority. The 0-spawn pure-FS fast path is used
/// only while Git's verified routing and include-free config proof (repo-local, global and system
/// config, plus the identity of a trusted, OS-managed native Git executable) for the repository
/// is still current; anything else — a config edit, an `[include]`/`[includeIf]`, a wrapper
/// script or shim, `GIT_EXEC_PATH`, an unprovable system config — falls back to Git discovery
/// and fails closed.
///
/// Not ported: `GitService`'s mutation epochs (a pure-FS read crossing an in-flight Git mutation
/// of the same repository is retried in TS); this verifier does not share `aiden-git`'s mutation
/// queue, so a crossing read returns the verdict it observed.
pub struct FsWorktreeVerifier {
    git_binary: String,
    env: EnvProvider,
    clock: Arc<dyn Clock>,
    verified: Mutex<HashMap<PathBuf, VerifiedRepoIdentityProof>>,
    spawns: AtomicUsize,
}

impl std::fmt::Debug for FsWorktreeVerifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FsWorktreeVerifier").field("git_binary", &self.git_binary).finish_non_exhaustive()
    }
}

/// Bound of the verified-proof cache (`cacheEntries`).
const VERIFIED_PROOF_ENTRIES: usize = 256;

impl FsWorktreeVerifier {
    /// A verifier running `git` from `PATH` with the process environment read on every call.
    pub fn new(_git: GitService) -> Self {
        Self::with_git_binary("git", Arc::new(EnvSnapshot::capture_all))
    }

    /// A verifier for `git_binary` (a `PATH` name or a path) whose environment is read from
    /// `env` on every call (TS `gitBinary` + `process.env`).
    pub fn with_git_binary(git_binary: impl Into<String>, env: EnvProvider) -> Self {
        Self {
            git_binary: git_binary.into(),
            env,
            clock: Arc::new(SystemClock::new()),
            verified: Mutex::new(HashMap::new()),
            spawns: AtomicUsize::new(0),
        }
    }

    /// How many Git processes this verifier has spawned (the TS tests count `run` calls).
    pub fn git_spawns(&self) -> usize {
        self.spawns.load(Ordering::SeqCst)
    }

    /// Reset [`Self::git_spawns`].
    pub fn reset_git_spawns(&self) {
        self.spawns.store(0, Ordering::SeqCst);
    }

    /// Ask Git about `repository_path` and publish the 0-spawn proof when it holds
    /// (`verifyAdmissionRepository`; TS `createWorktree` runs it before returning, which seeds
    /// the first admission).
    pub fn publish_proof(&self, repository_path: &Path) -> Result<(), String> {
        self.verify_admission_repository(repository_path)?.map(|_| ()).ok_or_else(|| NOT_A_REPOSITORY.to_owned())
    }

    fn git_env(&self) -> Environment {
        git_environment(&(self.env)(), ExecPlatform::current(), false)
    }

    fn resolve_executable(&self, cwd: &Path, env: &Environment) -> Option<String> {
        let snapshot = EnvSnapshot::from_pairs(env.iter().map(|(k, v)| (k.clone(), v.clone())));
        let deps = SystemDeps::new(Arc::clone(&self.clock));
        resolve_git_executable(&self.git_binary, &cwd.to_string_lossy(), &snapshot, None, &deps).ok()
    }

    /// `run(cwd, args, { allowExitCodes })`: `(exit code, stdout, stderr)`.
    fn run(&self, cwd: &Path, args: &[&str], allow_exit_codes: &[i32]) -> Result<(i32, String, String), String> {
        self.spawns.fetch_add(1, Ordering::SeqCst);
        let env = self.git_env();
        let binary = self.resolve_executable(cwd, &env).ok_or_else(|| GIT_UNAVAILABLE.to_owned())?;
        match run_process(&binary, args, cwd, &env, ProcessLimits::new(30_000, 16 * 1024 * 1024), None, &*self.clock) {
            ProcessEnd::Exited { code, stdout, stderr } => {
                let code = code.unwrap_or(-1);
                let stdout = String::from_utf8_lossy(&stdout).into_owned();
                let stderr = String::from_utf8_lossy(&stderr).into_owned();
                if code == 0 || allow_exit_codes.contains(&code) {
                    Ok((code, stdout, stderr))
                } else if stderr.is_empty() {
                    Err(format!("Git exited with code {code}"))
                } else {
                    Err(stderr)
                }
            }
            ProcessEnd::TimedOut => Err("Git did not finish in time.".to_owned()),
            ProcessEnd::OutputLimit { .. } => Err("Git produced more output than Aiden can safely process.".to_owned()),
            ProcessEnd::SpawnFailed(message) => Err(message),
            ProcessEnd::Aborted => Err("Git operation was cancelled.".to_owned()),
        }
    }

    /// `systemConfigEnvKey(env)`.
    fn system_config_env_key(&self, env: &Environment) -> String {
        let names = [
            "GIT_CONFIG_NOSYSTEM",
            "GIT_CONFIG_SYSTEM",
            "GIT_CONFIG_GLOBAL",
            "HOME",
            "XDG_CONFIG_HOME",
            "PATH",
            "DEVELOPER_DIR",
            "GIT_EXEC_PATH",
            "LD_PRELOAD",
            "DYLD_INSERT_LIBRARIES",
        ];
        let mut values = vec![Some(self.git_binary.clone())];
        values.extend(names.iter().map(|name| env.get(*name).cloned()));
        serde_json::to_string(&values).unwrap_or_default()
    }

    /// `executableIdentitySignature(canonicalCwd, env, expectedResolved, viaDarwinShim)`.
    fn executable_identity_signature(
        &self,
        cwd: &Path,
        env: &Environment,
        expected: &Path,
        via_darwin_shim: bool,
    ) -> Option<ExecutableChain> {
        if !cfg!(any(target_os = "macos", target_os = "linux")) || !is_trusted_direct_git_install_path(expected) {
            return None;
        }
        let candidates: Vec<PathBuf> = if self.git_binary.contains('/') {
            vec![resolve_from(cwd, Path::new(&self.git_binary))]
        } else {
            env.get("PATH")
                .map_or("/usr/bin:/bin", String::as_str)
                .split(':')
                .filter(|dir| dir.starts_with('/'))
                .map(|dir| Path::new(dir).join(&self.git_binary))
                .collect()
        };
        let mut parts = Vec::new();
        for candidate in candidates {
            if let Some(matched) = sign_executable_path_chain(&candidate) {
                if cfg!(target_os = "macos") && matched.real == Path::new(APPLE_SHIM) {
                    let routing = sign_darwin_shim_routing(env)?;
                    parts.push(format!("darwin-shim:{}", matched.signature));
                    parts.push(routing);
                    if via_darwin_shim {
                        let resolved = sign_executable_path_chain(expected)?;
                        if resolved.real != expected {
                            return None;
                        }
                        parts.push(format!("resolved:{}", resolved.signature));
                        return Some(ExecutableChain { signature: parts.join(";"), ..resolved });
                    }
                    continue;
                }
                if via_darwin_shim || matched.real != expected {
                    return None;
                }
                parts.push(matched.signature.clone());
                return Some(ExecutableChain { signature: parts.join(";"), ..matched });
            }
            match std::fs::symlink_metadata(&candidate) {
                Ok(metadata) => parts.push(format!("skip:{}:{}", candidate.display(), stat_signature(&metadata))),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    parts.push(format!("missing:{}", candidate.display()));
                }
                Err(_) => return None,
            }
        }
        None
    }

    /// `verifyDirectGitExecPath`: the resolved native binary is Git itself, not a compiled
    /// wrapper delegating to another Git.
    fn verify_direct_git_exec_path(&self, cwd: &Path, real: &Path, real_metadata: &std::fs::Metadata) -> bool {
        let Ok((_, stdout, _)) = self.run(cwd, &["--exec-path"], &[]) else { return false };
        let exec_path = stdout.strip_suffix("\r\n").or_else(|| stdout.strip_suffix('\n')).unwrap_or(&stdout);
        if exec_path.is_empty() || exec_path.contains(['\r', '\n', '\0']) || !Path::new(exec_path).is_absolute() {
            return false;
        }
        let Ok(exec_path_real) = std::fs::canonicalize(exec_path) else { return false };
        let install_prefix = real.parent().and_then(Path::parent).unwrap_or(Path::new("/"));
        if !exec_path_real.starts_with(install_prefix) {
            return false;
        }
        let Ok(exec_git_real) = std::fs::canonicalize(exec_path_real.join("git")) else { return false };
        let Ok(exec_git_metadata) = std::fs::metadata(&exec_git_real) else { return false };
        if !exec_git_metadata.is_file() {
            return false;
        }
        if cfg!(target_os = "linux")
            && !(is_root_owned_non_writable_chain(&exec_path_real) && is_root_owned_non_writable_chain(&exec_git_real))
        {
            return false;
        }
        if exec_git_real == real || dev_ino(&exec_git_metadata) == dev_ino(real_metadata) {
            return true;
        }
        // Stock Debian/Ubuntu ship `/usr/lib/git-core/git` as a byte-identical copy.
        if exec_git_metadata.len() != real_metadata.len() {
            return false;
        }
        match (
            sha256_bounded_no_follow(real, MAX_DIRECT_GIT_BINARY_HASH_BYTES),
            sha256_bounded_no_follow(&exec_git_real, MAX_DIRECT_GIT_BINARY_HASH_BYTES),
        ) {
            (Some(left), Some(right)) => left == right,
            _ => false,
        }
    }

    /// `resolveSystemConfigPaths`: the exact system config files Git reads, or `None` when the
    /// origin cannot be proven.
    fn resolve_system_config_paths(&self, cwd: &Path, env: &Environment) -> Option<Vec<PathBuf>> {
        if let Some(value) = env.get("GIT_CONFIG_NOSYSTEM") {
            let normalized = value.trim().to_ascii_lowercase();
            if matches!(normalized.as_str(), "1" | "true" | "yes" | "on") {
                return Some(Vec::new());
            }
            if !matches!(normalized.as_str(), "" | "0" | "false" | "no" | "off") {
                return None;
            }
        }
        if let Some(system) = env.get("GIT_CONFIG_SYSTEM") {
            if system.is_empty() || system == "/dev/null" {
                return Some(Vec::new());
            }
            return Some(vec![resolve_from(cwd, Path::new(system))]);
        }
        let (code, stdout, stderr) =
            self.run(cwd, &["config", "--system", "--list", "--show-origin", "-z"], &[128]).ok()?;
        if code == 0 {
            // An existing empty/comment-only system config emits no origin record.
            if stdout.is_empty() {
                return None;
            }
            let tokens: Vec<&str> = stdout.split('\0').collect();
            if tokens.len() < 3 || tokens.last() != Some(&"") || !(tokens.len() - 1).is_multiple_of(2) {
                return None;
            }
            let mut origins: Vec<PathBuf> = Vec::new();
            for pair in tokens[..tokens.len() - 1].chunks(2) {
                let file = pair[0].strip_prefix("file:").filter(|file| !file.is_empty())?;
                let resolved = resolve_from(cwd, Path::new(file));
                if !origins.contains(&resolved) {
                    origins.push(resolved);
                }
            }
            return (!origins.is_empty()).then_some(origins);
        }
        if code == 128 {
            let marker = "unable to read config file '";
            if let Some(start) = stderr.find(marker) {
                let rest = &stderr[start + marker.len()..];
                if let Some(end) = rest.find("': No such file or directory") {
                    let file = &rest[..end];
                    if !file.is_empty() {
                        return Some(vec![resolve_from(cwd, Path::new(file))]);
                    }
                }
            }
        }
        None
    }

    /// `admissionConfigPaths`: every routing path, and the config files among them.
    fn admission_config_paths(
        cwd: &Path,
        env: &Environment,
        identity_paths: &[PathBuf],
        repo_config_files: &[PathBuf],
        system_config_paths: &[PathBuf],
    ) -> (Vec<PathBuf>, Vec<PathBuf>) {
        fn add(list: &mut Vec<PathBuf>, path: &Path) {
            if !list.iter().any(|entry| entry == path) {
                list.push(path.to_path_buf());
            }
        }
        let mut all = Vec::new();
        let mut config_files = Vec::new();
        for path in identity_paths {
            add(&mut all, path);
        }
        for path in repo_config_files {
            add(&mut config_files, path);
        }
        let mut add_config = |path: PathBuf| {
            add(&mut all, &path);
            add(&mut config_files, &path);
        };
        if let Some(global) = env.get("GIT_CONFIG_GLOBAL") {
            if !global.is_empty() && global != "/dev/null" {
                add_config(resolve_from(cwd, Path::new(global)));
            }
        } else if let Some(home) = env.get("HOME").filter(|home| !home.is_empty()) {
            add_config(Path::new(home).join(".gitconfig"));
            let xdg = env
                .get("XDG_CONFIG_HOME")
                .filter(|xdg| !xdg.is_empty())
                .map_or_else(|| Path::new(home).join(".config"), PathBuf::from);
            add_config(xdg.join("git").join("config"));
        }
        for path in system_config_paths {
            add_config(path.clone());
        }
        (all, config_files)
    }

    /// `rootReadIdentity(cwd)`: the routing files of a repository root.
    fn root_read_identity(cwd: &Path) -> Option<RootReadIdentity> {
        let marker = cwd.join(".git");
        let base_paths = vec![cwd.to_path_buf(), marker.clone()];
        let base_signature = repository_signature(&base_paths)?;
        let marker_metadata = std::fs::symlink_metadata(&marker).ok()?;
        let read_pointer = |path: &Path| -> Result<String, bool> {
            match read_bounded_no_follow(path, 4_096) {
                BoundedRead::Ok(text) => Ok(text),
                BoundedRead::Missing => Err(true),
                BoundedRead::Refused => Err(false),
            }
        };
        let git_dir = if marker_metadata.is_file() {
            let pointer = read_pointer(&marker).ok()?;
            let target = pointer.strip_prefix("gitdir: ")?;
            resolve_from(cwd, Path::new(target.trim()))
        } else if marker_metadata.is_dir() {
            marker.clone()
        } else {
            return None;
        };
        let common_pointer = git_dir.join("commondir");
        let admin_paths = vec![git_dir.clone(), common_pointer.clone()];
        let admin_signature = repository_signature(&admin_paths)?;
        let common_path = match read_pointer(&common_pointer) {
            Ok(text) => resolve_from(&git_dir, Path::new(text.trim())),
            Err(true) => git_dir.clone(),
            Err(false) => return None,
        };
        let common_dir = std::fs::canonicalize(&common_path).ok()?;
        let config_files = vec![git_dir.join("config"), git_dir.join("config.worktree"), common_dir.join("config")];
        let mut paths = base_paths.clone();
        paths.extend(admin_paths.iter().cloned());
        paths.push(common_path);
        paths.push(common_dir.clone());
        paths.extend(config_files.iter().cloned());
        repository_signature(&paths)?;
        // Pointer parsing must describe the same routing files as the proof.
        if repository_signature(&base_paths)? != base_signature
            || repository_signature(&admin_paths)? != admin_signature
        {
            return None;
        }
        Some(RootReadIdentity { paths, config_files, common_dir })
    }

    /// `pureFsAdmissionProof(canonicalCwd)`.
    fn pure_fs_admission_proof(&self, cwd: &Path) -> Option<VerifiedRepoIdentityProof> {
        let identity = Self::root_read_identity(cwd)?;
        let env = self.git_env();
        if ["GIT_EXEC_PATH", "LD_PRELOAD", "DYLD_INSERT_LIBRARIES"].iter().any(|name| env.contains_key(*name)) {
            return None;
        }
        let system_config_key = self.system_config_env_key(&env);
        let fresh = PathBuf::from(self.resolve_executable(cwd, &env)?);
        let mut via_darwin_shim = false;
        let mut exec_before = self.executable_identity_signature(cwd, &env, &fresh, false);
        if exec_before.is_none() && cfg!(target_os = "macos") {
            via_darwin_shim = true;
            exec_before = self.executable_identity_signature(cwd, &env, &fresh, true);
        }
        let exec_before = exec_before?;
        if !is_native_executable_binary(&exec_before.real) {
            return None;
        }
        if cfg!(target_os = "linux") && !is_root_owned_non_writable_chain(&exec_before.real) {
            return None;
        }
        let binary_proven = !cfg!(target_os = "macos") || self.verify_apple_signed_git_binary(&exec_before.real);
        if !binary_proven || !self.verify_direct_git_exec_path(cwd, &exec_before.real, &exec_before.real_metadata) {
            return None;
        }
        let system_config_paths = self.resolve_system_config_paths(cwd, &env)?;
        let (all_paths, config_files) =
            Self::admission_config_paths(cwd, &env, &identity.paths, &identity.config_files, &system_config_paths);
        let before = repository_signature(&all_paths)?;
        for file in &config_files {
            match read_bounded_no_follow(file, 256 * 1024) {
                BoundedRead::Ok(text) if has_include_directive(&text) => return None,
                BoundedRead::Ok(_) | BoundedRead::Missing => {}
                // Symlinked, empty, oversized or unreadable config cannot be proven include-free.
                BoundedRead::Refused => return None,
            }
        }
        let after = repository_signature(&all_paths)?;
        let exec_after = self.executable_identity_signature(cwd, &env, &fresh, via_darwin_shim)?;
        if after != before || exec_after.signature != exec_before.signature {
            return None;
        }
        Some(VerifiedRepoIdentityProof {
            common_dir: identity.common_dir,
            identity_paths: identity.paths,
            system_config_key,
            system_config_paths,
            resolved_executable: exec_after.real,
            via_darwin_shim,
            exec_signature: exec_after.signature,
            paths: all_paths,
            signature: after,
        })
    }

    /// `verifyAppleSignedGitBinary(realPath)`: an unmodified Apple `com.apple.git` binary.
    fn verify_apple_signed_git_binary(&self, real: &Path) -> bool {
        if !cfg!(target_os = "macos") {
            return false;
        }
        let env: Environment = [("PATH", "/usr/bin:/bin"), ("LANG", "C"), ("LC_ALL", "C")]
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        let real = real.to_string_lossy();
        matches!(
            run_process(
                "/usr/bin/codesign",
                &["--verify", "--strict", "-R", "=anchor apple and identifier \"com.apple.git\"", "--", &real],
                Path::new("/"),
                &env,
                ProcessLimits::new(2_000, 16_384),
                None,
                &*self.clock,
            ),
            ProcessEnd::Exited { code: Some(0), .. }
        )
    }

    /// `isVerifiedRepoIdentityCurrent(canonicalCwd, verified)`.
    fn is_verified_repo_identity_current(&self, cwd: &Path, verified: &VerifiedRepoIdentityProof) -> bool {
        let env = self.git_env();
        if ["GIT_EXEC_PATH", "LD_PRELOAD", "DYLD_INSERT_LIBRARIES"].iter().any(|name| env.contains_key(*name)) {
            return false;
        }
        if self.system_config_env_key(&env) != verified.system_config_key {
            return false;
        }
        let (all_paths, _) =
            Self::admission_config_paths(cwd, &env, &verified.identity_paths, &[], &verified.system_config_paths);
        if all_paths != verified.paths {
            return false;
        }
        repository_signature(&verified.paths).as_deref() == Some(verified.signature.as_str())
            && self
                .executable_identity_signature(cwd, &env, &verified.resolved_executable, verified.via_darwin_shim)
                .is_some_and(|current| current.signature == verified.exec_signature)
    }

    fn proof(&self, cwd: &Path) -> Option<VerifiedRepoIdentityProof> {
        self.verified.lock().ok().and_then(|map| map.get(cwd).cloned())
    }

    fn forget_proof(&self, cwd: &Path) {
        if let Ok(mut map) = self.verified.lock() {
            map.remove(cwd);
        }
    }

    /// `repository(cwd)`.
    fn repository(&self, cwd: &Path) -> Result<Option<GitRepository>, String> {
        let Ok(canonical) = std::fs::canonicalize(cwd) else { return Ok(None) };
        let (code, stdout, _) = self.run(
            &canonical,
            &["rev-parse", "--is-inside-work-tree", "--show-toplevel", "--git-common-dir"],
            &[128],
        )?;
        if code != 0 {
            self.forget_proof(&canonical);
            return Ok(None);
        }
        let raw = stdout.strip_suffix("\r\n").or_else(|| stdout.strip_suffix('\n')).unwrap_or(&stdout);
        let lines: Vec<&str> = raw.lines().collect();
        let (top_level, common) = if lines.len() == 3 {
            if lines[0].trim() != "true" {
                self.forget_proof(&canonical);
                return Ok(None);
            }
            (lines[1].to_owned(), lines[2].to_owned())
        } else {
            // Paths with embedded newlines: ask one question at a time.
            let (code, inside, _) = self.run(&canonical, &["rev-parse", "--is-inside-work-tree"], &[128])?;
            if code != 0 || inside.trim() != "true" {
                self.forget_proof(&canonical);
                return Ok(None);
            }
            let (_, top, _) = self.run(&canonical, &["rev-parse", "--show-toplevel"], &[])?;
            let (_, common, _) = self.run(&canonical, &["rev-parse", "--git-common-dir"], &[])?;
            (top.trim_end().to_owned(), common.trim_end().to_owned())
        };
        let top_level = std::fs::canonicalize(&top_level).map_err(|error| error.to_string())?;
        let common_dir =
            std::fs::canonicalize(resolve_from(&canonical, Path::new(&common))).map_err(|error| error.to_string())?;
        Ok(Some(GitRepository { cwd: canonical, top_level, common_dir }))
    }

    /// `verifyAdmissionRepository(cwd)`: Git discovery, publishing the 0-spawn proof only when the
    /// proof taken before discovery still describes what Git found.
    fn verify_admission_repository(&self, cwd: &Path) -> Result<Option<GitRepository>, String> {
        let canonical = std::fs::canonicalize(cwd).ok();
        let before = canonical.as_deref().and_then(|cwd| self.pure_fs_admission_proof(cwd));
        let repo = self.repository(cwd)?;
        match (&repo, &canonical, before) {
            (Some(repo), Some(canonical), Some(before))
                if &repo.cwd == canonical
                    && canonical == &repo.top_level
                    && before.common_dir == repo.common_dir
                    && self.is_verified_repo_identity_current(canonical, &before) =>
            {
                if let Ok(mut map) = self.verified.lock() {
                    if map.len() >= VERIFIED_PROOF_ENTRIES && !map.contains_key(canonical) {
                        map.clear();
                    }
                    map.insert(canonical.clone(), before);
                }
            }
            (_, Some(canonical), _) => self.forget_proof(canonical),
            _ => {}
        }
        Ok(repo)
    }

    /// `resolveCommonDirPureFs(cwd)`.
    fn resolve_common_dir_pure_fs(cwd: &Path) -> Option<PathBuf> {
        let canonical = std::fs::canonicalize(cwd).ok()?;
        let dot_git = canonical.join(".git");
        let metadata = std::fs::symlink_metadata(&dot_git).ok()?;
        let git_dir = if metadata.is_dir() {
            dot_git
        } else if metadata.is_file() {
            let BoundedRead::Ok(text) = read_bounded_no_follow(&dot_git, 4_096) else { return None };
            let target = text.trim().strip_prefix("gitdir:")?.trim().to_owned();
            if target.is_empty() {
                return None;
            }
            resolve_from(&canonical, Path::new(&target))
        } else {
            return None;
        };
        let canonical_git_dir = std::fs::canonicalize(&git_dir).ok()?;
        match read_bounded_no_follow(&canonical_git_dir.join("commondir"), 4_096) {
            BoundedRead::Ok(text) => {
                let raw = text.trim();
                if raw.is_empty() {
                    return None;
                }
                std::fs::canonicalize(resolve_from(&canonical_git_dir, Path::new(raw))).ok()
            }
            BoundedRead::Missing => {
                let head = std::fs::symlink_metadata(canonical_git_dir.join("HEAD")).ok()?;
                head.is_file().then_some(canonical_git_dir)
            }
            BoundedRead::Refused => None,
        }
    }

    /// `branchRefExistsPureFs(commonDir, branch)`.
    fn branch_ref_exists_pure_fs(common_dir: &Path, branch: &str) -> PureFs {
        if branch.is_empty()
            || branch.contains('\0')
            || branch.contains("..")
            || branch.starts_with('/')
            || branch.ends_with('/')
        {
            return PureFs::Verdict(false);
        }
        // Reftable repositories store branches elsewhere.
        match std::fs::symlink_metadata(common_dir.join("reftable")) {
            Ok(metadata) if metadata.is_dir() => return PureFs::Fallback,
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return PureFs::Fallback,
        }
        let parts: Vec<&str> = branch.split('/').collect();
        if parts.iter().any(|part| part.is_empty() || *part == "." || *part == "..") {
            return PureFs::Verdict(false);
        }
        let mut loose = common_dir.join("refs").join("heads");
        for part in &parts {
            loose.push(part);
        }
        match read_bounded_no_follow(&loose, 512) {
            BoundedRead::Ok(text) if !text.trim().is_empty() => return PureFs::Verdict(true),
            BoundedRead::Ok(_) | BoundedRead::Missing => {}
            BoundedRead::Refused => return PureFs::Verdict(false),
        }
        let packed = match read_bounded_no_follow(&common_dir.join("packed-refs"), 16 * 1024 * 1024) {
            BoundedRead::Ok(text) => text,
            BoundedRead::Missing => return PureFs::Verdict(false),
            BoundedRead::Refused => return PureFs::Fallback,
        };
        let suffix = format!(" refs/heads/{branch}");
        for line in packed.lines() {
            if line.is_empty() || line.starts_with('#') || line.starts_with('^') {
                continue;
            }
            if line.ends_with(&suffix)
                && let Some(space) = line.find(' ')
                && space >= 40
                && line[space..] == suffix
            {
                return PureFs::Verdict(true);
            }
        }
        PureFs::Verdict(false)
    }

    /// `managedWorktreeUsablePureFs`.
    fn managed_worktree_usable_pure_fs(common_dir: &Path, managed: &ManagedWorktree) -> PureFs {
        let registrations_root = resolve_from(common_dir, Path::new("worktrees"));
        let resolved_git_dir = normalize(&managed.worktree_git_dir);
        let Ok(admin) = std::fs::symlink_metadata(&resolved_git_dir) else { return PureFs::Verdict(false) };
        if !admin.is_dir() {
            return PureFs::Verdict(false);
        }
        let Ok(canonical_admin) = std::fs::canonicalize(&resolved_git_dir) else { return PureFs::Verdict(false) };
        if canonical_admin.parent() != Some(registrations_root.as_path()) || canonical_admin.file_name().is_none() {
            return PureFs::Verdict(false);
        }
        // Per-worktree config (`core.bare`, `core.worktree`) must be evaluated by Git.
        match std::fs::symlink_metadata(canonical_admin.join("config.worktree")) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            _ => return PureFs::Fallback,
        }
        let read = |name: &str, max: u64| match read_bounded_no_follow(&canonical_admin.join(name), max) {
            BoundedRead::Ok(text) => Some(text),
            _ => None,
        };
        let (Some(owner), Some(gitdir), Some(commondir), Some(head)) =
            (read(WORKTREE_OWNER_MARKER, 128), read("gitdir", 4_096), read("commondir", 4_096), read("HEAD", 4_096))
        else {
            return PureFs::Verdict(false);
        };
        if owner.trim() != managed.ownership_token || head.trim() != format!("ref: refs/heads/{}", managed.branch) {
            return PureFs::Verdict(false);
        }
        let common_target = resolve_from(&canonical_admin, Path::new(commondir.trim()));
        if std::fs::canonicalize(&common_target).ok().as_deref() != Some(common_dir) {
            return PureFs::Verdict(false);
        }
        let git_file = Path::new(gitdir.trim());
        if git_file.file_name() != Some(std::ffi::OsStr::new(".git")) {
            return PureFs::Verdict(false);
        }
        let absolute_git_file = resolve_from(&canonical_admin, git_file);
        let registered = absolute_git_file.parent().unwrap_or(Path::new("/"));
        if normalize(registered) != normalize(&managed.worktree_path) {
            return PureFs::Verdict(false);
        }
        match Self::branch_ref_exists_pure_fs(common_dir, &managed.branch) {
            PureFs::Fallback => return PureFs::Fallback,
            PureFs::Verdict(false) => return PureFs::Verdict(false),
            PureFs::Verdict(true) => {}
        }
        PureFs::Verdict(managed_worktree_checkout_matches(
            &managed.worktree_path,
            &canonical_admin,
            managed.worktree_device,
            managed.worktree_inode,
        ))
    }

    /// `managedWorktreeRegistration` for a record that carries its administrative identity.
    fn managed_worktree_registration(
        repo: &GitRepository,
        worktrees: &[GitWorktree],
        managed: &ManagedWorktree,
    ) -> Result<Option<GitWorktree>, String> {
        let candidate = normalize(&managed.worktree_git_dir);
        if candidate.parent() != Some(repo.common_dir.join("worktrees").as_path()) || candidate.file_name().is_none() {
            return Err("The managed worktree identity is invalid.".to_owned());
        }
        if !is_owner_token(&managed.ownership_token) {
            return Err("The managed worktree ownership is invalid.".to_owned());
        }
        let owner_path = candidate.join(WORKTREE_OWNER_MARKER);
        let stat = |path: &Path| std::fs::symlink_metadata(path);
        let (directory, git_marker, owner_marker) =
            match (stat(&candidate), stat(&candidate.join("gitdir")), stat(&owner_path)) {
                (Ok(a), Ok(b), Ok(c)) => (a, b, c),
                (Err(error), _, _) | (_, Err(error), _) | (_, _, Err(error))
                    if error.kind() == std::io::ErrorKind::NotFound =>
                {
                    return Ok(None);
                }
                _ => return Err("The managed worktree identity could not be verified.".to_owned()),
            };
        if !directory.is_dir()
            || !git_marker.is_file()
            || git_marker.len() == 0
            || git_marker.len() > 4_096
            || !owner_marker.is_file()
            || owner_marker.len() == 0
            || owner_marker.len() > 128
        {
            return Err("The managed worktree identity could not be verified.".to_owned());
        }
        let read = |path: &Path| match std::fs::read_to_string(path) {
            Ok(text) => Ok(Some(text)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.to_string()),
        };
        let (Some(git_file), Some(token)) = (read(&candidate.join("gitdir"))?, read(&owner_path)?) else {
            return Ok(None);
        };
        if token.trim() != managed.ownership_token {
            return Err("The managed worktree ownership could not be verified.".to_owned());
        }
        let git_file = Path::new(git_file.trim());
        if git_file.file_name() != Some(std::ffi::OsStr::new(".git")) {
            return Err("The managed worktree identity could not be verified.".to_owned());
        }
        let registered = resolve_from(&candidate, git_file).parent().map(Path::to_path_buf).unwrap_or_default();
        Ok(worktrees.iter().find(|worktree| normalize(&worktree.path) == normalize(&registered)).cloned())
    }

    /// The TS `managedWorktreeUsable` contract: `Ok(false)` when the record no longer describes
    /// an Aiden-owned checkout, `Err` when Git itself refuses (for example the source is no longer
    /// a repository).
    pub fn verify(&self, managed: &ManagedWorktree) -> Result<bool, String> {
        if managed.worktree_git_dir.as_os_str().is_empty()
            || !is_owner_token(&managed.ownership_token)
            || !is_safe_integer(managed.worktree_device)
            || !is_safe_integer(managed.worktree_inode)
        {
            return Ok(false);
        }
        let canonical_cwd = std::fs::canonicalize(&managed.repository_path).ok();
        if let Some(cwd) = canonical_cwd.as_deref()
            && let Some(verified) = self.proof(cwd)
            && self.is_verified_repo_identity_current(cwd, &verified)
            && Self::resolve_common_dir_pure_fs(cwd).as_ref() == Some(&verified.common_dir)
            && let PureFs::Verdict(direct) = Self::managed_worktree_usable_pure_fs(&verified.common_dir, managed)
            && self.is_verified_repo_identity_current(cwd, &verified)
        {
            return Ok(direct);
        }
        let repo =
            self.verify_admission_repository(&managed.repository_path)?.ok_or_else(|| NOT_A_REPOSITORY.to_owned())?;
        let (_, listing, _) = self.run(&repo.cwd, &["worktree", "list", "--porcelain", "-z"], &[])?;
        let worktrees = parse_git_worktrees(&listing);
        let Some(registered) = Self::managed_worktree_registration(&repo, &worktrees, managed)? else {
            return Ok(false);
        };
        if normalize(&registered.path) != normalize(&managed.worktree_path)
            || registered.branch.as_deref() != Some(managed.branch.as_str())
        {
            return Ok(false);
        }
        Ok(managed_worktree_checkout_matches(
            &managed.worktree_path,
            &managed.worktree_git_dir,
            managed.worktree_device,
            managed.worktree_inode,
        ))
    }
}

/// `managedWorktreeCheckoutGitDir`: the administrative directory the checkout's `.git` file
/// names, when the checkout is still the captured directory.
fn managed_worktree_checkout_git_dir(worktree_path: &Path, device: i64, inode: i64) -> Option<PathBuf> {
    let checkout = std::fs::symlink_metadata(worktree_path).ok()?;
    let git_file = worktree_path.join(".git");
    let git_metadata = std::fs::symlink_metadata(&git_file).ok()?;
    let (dev, ino) = dev_ino(&checkout);
    if !checkout.is_dir()
        || i64::try_from(dev).ok() != Some(device)
        || i64::try_from(ino).ok() != Some(inode)
        || !git_metadata.is_file()
        || git_metadata.len() == 0
        || git_metadata.len() > 4_096
    {
        return None;
    }
    let contents = std::fs::read_to_string(&git_file).ok()?;
    let target = contents.trim().strip_prefix("gitdir:")?.trim().to_owned();
    if target.is_empty() {
        return None;
    }
    Some(resolve_from(worktree_path, Path::new(&target)))
}

/// `managedWorktreeCheckoutMatches`.
fn managed_worktree_checkout_matches(worktree_path: &Path, git_dir: &Path, device: i64, inode: i64) -> bool {
    let Some(checkout_git_dir) = managed_worktree_checkout_git_dir(worktree_path, device, inode) else {
        return false;
    };
    if checkout_git_dir != normalize(git_dir) {
        return false;
    }
    match (std::fs::canonicalize(&checkout_git_dir), std::fs::canonicalize(git_dir)) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_workspace_without_a_managed_record_is_admitted() {
        let mut yes = |_: &ManagedWorktree| Ok(true);
        let mut yes_2 = |_: &ManagedWorktree| Ok(true);
        assert!(
            assert_managed_worktree_admission(Some(Path::new("/tmp/plain")), None, &mut yes, &mut yes_2).is_ok(),
            "an ordinary workspace needs no managed marker"
        );
    }

    #[test]
    fn include_directives_are_detected_like_the_ts_pattern() {
        assert!(has_include_directive("[include]\n\tpath = x\n"));
        assert!(has_include_directive("\u{feff}  [ includeIf \"gitdir:/x\"]\n"));
        assert!(has_include_directive("[user]\n[INCLUDE]\n"));
        assert!(!has_include_directive("[user]\n\tname = include\n"));
        assert!(!has_include_directive("[includes]\n"));
    }

    #[test]
    fn owner_tokens_are_lowercase_v4_uuids() {
        assert!(is_owner_token("00000000-0000-4000-8000-000000000000"));
        assert!(!is_owner_token("00000000-0000-4000-8000-00000000000A"));
        assert!(!is_owner_token("00000000-0000-3000-8000-000000000000"));
    }
}
