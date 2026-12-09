//! Managed-worktree quarantine removal (`main/services/managed-worktree-remover.ts` and its native
//! helper `native/worktree-remover/main.c`, exercised by `scripts/worktree-remover.test.mjs`).
//!
//! The TS app spawned `aiden-worktree-remover`; [`native`] is that helper in process, with the
//! same descriptor discipline and the same exit codes, and the public functions here are the TS
//! wrapper around it:
//!
//! 1. the quarantine `.aiden-removing-<token>` is renamed (`RENAME_EXCL`) to
//!    `.aiden-authorizing-<token>` through the held parent descriptor and opened no-follow; the
//!    held descriptor must be the captured device/inode;
//! 2. the whole tree is captured twice per directory into a stable snapshot (directories, regular
//!    files and symlinks on the root's device only) and persisted as an exclusive `0600`
//!    `.aiden-removal-manifest-<token>` whose SHA-256 is the manifest digest;
//! 3. the caller authorizes that digest (the deletion journal records it durably), or resumes a
//!    digest it already authorized;
//! 4. every entry is first renamed to an unpredictable `.aiden-isolated-<binding>` name bound to
//!    the manifest, re-verified, then captured again under `.aiden-capture-<random>` and only that
//!    captured object is unlinked; directories are recursed through held descriptors. Anything that
//!    is not exactly the authorized object is restored and the removal fails closed
//!    (`mutation_detected` / `identity_changed`), preserving data for review;
//! 5. the manifest sidecar is finalized through `.finalizing` and `.deleting` capture phases.
//!
//! Symlinks inside the tree are removed as links, never followed. The helper's environment-driven
//! test pauses are [`native::with_pauses`]: the hook runs at the same named points and can let the
//! helper continue, fail, or "SIGKILL" it (stop immediately with no restoration, as a crash would).
//!
//! The POSIX session audit enumerates processes with `/bin/ps -A -o pid=` on Apple platforms
//! (instead of `proc_listpids`, which needs `unsafe`) and `/proc` on Linux (after the same
//! `/proc` mount completeness check), and asks `getsid` for each process.

use std::cell::RefCell;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use rustix::fs::{self as rfs, AtFlags, Mode, OFlags, RenameFlags, Stat};
use rustix::io::Errno;
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::file_io::{file_type, stat_ctime, stat_device, stat_inode, stat_mode, stat_mtime, stat_nlink};

/// Why a removal did not finish.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManagedWorktreeRemovalFailure {
    /// The checkout is no longer the captured directory.
    IdentityChanged,
    /// The checkout changed after it was scanned.
    MutationDetected,
    /// A filesystem call failed.
    IoFailed,
    /// The request was malformed.
    InvalidInput,
}

impl ManagedWorktreeRemovalFailure {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::IdentityChanged => "identity_changed",
            Self::MutationDetected => "mutation_detected",
            Self::IoFailed => "io_failed",
            Self::InvalidInput => "invalid_input",
        }
    }

    fn from_wire(value: &str) -> Option<Self> {
        match value {
            "identity_changed" => Some(Self::IdentityChanged),
            "mutation_detected" => Some(Self::MutationDetected),
            "io_failed" => Some(Self::IoFailed),
            "invalid_input" => Some(Self::InvalidInput),
            _ => None,
        }
    }
}

/// A removal failed.
#[derive(Debug, Error)]
#[error("{}", self.message())]
pub struct ManagedWorktreeRemoverError {
    /// The failure kind.
    pub failure: ManagedWorktreeRemovalFailure,
}

impl ManagedWorktreeRemoverError {
    /// A failure of `kind`.
    pub fn new(failure: ManagedWorktreeRemovalFailure) -> Self {
        Self { failure }
    }

    /// The user-facing sentence (TS copy).
    pub fn message(&self) -> &'static str {
        match self.failure {
            ManagedWorktreeRemovalFailure::MutationDetected | ManagedWorktreeRemovalFailure::IdentityChanged => {
                "The managed worktree changed during deletion and was preserved for review."
            }
            _ => "Aiden could not safely remove the managed worktree quarantine.",
        }
    }
}

fn remover_error(failure: ManagedWorktreeRemovalFailure) -> ManagedWorktreeRemoverError {
    ManagedWorktreeRemoverError::new(failure)
}

/// A removal failed in the helper, or the caller's authorization rejected the scanned manifest
/// (TS rethrows the authorization rejection unchanged).
#[derive(Debug, Error)]
pub enum ManagedWorktreeRemoveDirectoryError<E> {
    /// The helper failed.
    #[error(transparent)]
    Remover(#[from] ManagedWorktreeRemoverError),
    /// `authorize` rejected; the quarantine was restored.
    #[error("the removal authorization was rejected")]
    Authorization(E),
}

/// The exact directory a removal is allowed to touch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedWorktreeDirectoryIdentity {
    /// The `.aiden-removing-<token>` path.
    pub path: PathBuf,
    /// Captured device.
    pub device: i64,
    /// Captured inode.
    pub inode: i64,
    /// The manifest digest the deletion journal durably authorized, when resuming.
    pub authorized_manifest_digest: Option<String>,
}

/// One `aiden-worktree-remover remove` invocation (TS `removeManagedWorktreeDirectory`'s argv).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelperRemove<'a> {
    /// The quarantine's parent directory (`--parent`).
    pub parent: &'a Path,
    /// The quarantine's name (`--name`).
    pub name: &'a str,
    /// The captured device (`--device`).
    pub device: i64,
    /// The captured inode (`--inode`).
    pub inode: i64,
    /// `fresh` or `resume` (`--manifest-mode`).
    pub manifest_mode: &'a str,
}

/// The `aiden-worktree-remover` helper a removal drives.
///
/// [`InProcessHelper`] is the helper the apps install: [`native`] in process. A host that ships
/// Electron's packaged helper binary can drive that instead through
/// [`crate::remover_process::ExternalHelper`], which spawns it with the exact argv and sandboxed
/// environment TS uses.
pub trait ManagedWorktreeHelper {
    /// `aiden-worktree-remover remove …`. `respond` answers the `ready:<isolated>:<digest>` line
    /// with the parent's one stdin line (`continue` / `resume:<digest>` / `abort`).
    fn remove(
        &mut self,
        request: &HelperRemove<'_>,
        respond: &mut dyn FnMut(&str, &str) -> String,
    ) -> native::NativeResult;

    /// `aiden-worktree-remover finalize-manifest --parent <p> --token <t> --digest <d>`.
    fn finalize_manifest(&mut self, parent: &Path, token: &str, digest: &str) -> native::NativeResult;
}

/// The in-process helper: [`native`] behind [`ManagedWorktreeHelper`].
#[derive(Debug, Default)]
pub struct InProcessHelper;

impl ManagedWorktreeHelper for InProcessHelper {
    fn remove(
        &mut self,
        request: &HelperRemove<'_>,
        respond: &mut dyn FnMut(&str, &str) -> String,
    ) -> native::NativeResult {
        native::remove(
            request.parent.as_os_str(),
            OsStr::new(request.name),
            &request.device.to_string(),
            &request.inode.to_string(),
            request.manifest_mode,
            respond,
        )
    }

    fn finalize_manifest(&mut self, parent: &Path, token: &str, digest: &str) -> native::NativeResult {
        native::finalize_manifest(parent.as_os_str(), token, digest)
    }
}

const MAX_SAFE_INTEGER: i64 = (1 << 53) - 1;

fn valid_token(token: &[u8]) -> bool {
    !token.is_empty() && token.iter().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

/// `removalToken(targetPath)`.
fn removal_token(target: &Path) -> Option<String> {
    let name = target.file_name()?.to_str()?;
    let rest = name.strip_prefix(".aiden-removing-").or_else(|| name.strip_prefix(".aiden-authorizing-"))?;
    valid_token(rest.as_bytes()).then(|| rest.to_owned())
}

fn removal_manifest_path(target: &Path, token: &str) -> Option<PathBuf> {
    Some(target.parent()?.join(format!(".aiden-removal-manifest-{token}")))
}

fn manifest_candidates(manifest: &Path) -> Vec<PathBuf> {
    vec![
        manifest.to_path_buf(),
        PathBuf::from(format!("{}.finalizing", manifest.display())),
        PathBuf::from(format!("{}.deleting", manifest.display())),
    ]
}

fn is_digest(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Inspect only the three exact sidecar-phase pathnames. This deliberately does not open, hash, or
/// remove unjournaled content; callers use presence as a fail-closed recovery signal when no
/// digest was durably authorized.
pub fn managed_worktree_removal_manifest_present(target_path: &Path) -> Result<bool, ManagedWorktreeRemoverError> {
    let token = removal_token(target_path).filter(|_| target_path.is_absolute());
    let Some(manifest) = token.and_then(|token| removal_manifest_path(target_path, &token)) else {
        return Err(remover_error(ManagedWorktreeRemovalFailure::InvalidInput));
    };
    let present = || -> Result<bool, ManagedWorktreeRemoverError> {
        for candidate in manifest_candidates(&manifest) {
            match std::fs::symlink_metadata(&candidate) {
                Ok(_) => return Ok(true),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => return Err(remover_error(ManagedWorktreeRemovalFailure::IoFailed)),
            }
        }
        Ok(false)
    };
    if present()? {
        return Ok(true);
    }
    let parent = manifest.parent().ok_or_else(|| remover_error(ManagedWorktreeRemovalFailure::IoFailed))?;
    File::open(parent)
        .and_then(|directory| directory.sync_all())
        .map_err(|_| remover_error(ManagedWorktreeRemovalFailure::IoFailed))?;
    present()
}

fn failure_from_native(result: &native::NativeResult) -> ManagedWorktreeRemovalFailure {
    let wire = result.stderr.trim();
    match (result.code, wire) {
        (Some(21), "mutation_detected") => ManagedWorktreeRemovalFailure::MutationDetected,
        (Some(22), "io_failed") => ManagedWorktreeRemovalFailure::IoFailed,
        (Some(64), "invalid_input") => ManagedWorktreeRemovalFailure::InvalidInput,
        _ => ManagedWorktreeRemovalFailure::IoFailed,
    }
}

/// Complete the cancellation-safe sidecar cleanup only when it still matches the exact manifest
/// digest durably authorized by the deletion journal.
pub fn finalize_managed_worktree_removal_manifest(
    target_path: &Path,
    expected_digest: &str,
) -> Result<(), ManagedWorktreeRemoverError> {
    finalize_managed_worktree_removal_manifest_with_helper(target_path, expected_digest, &mut InProcessHelper)
}

/// [`finalize_managed_worktree_removal_manifest`] over `helper`.
pub fn finalize_managed_worktree_removal_manifest_with_helper(
    target_path: &Path,
    expected_digest: &str,
    helper: &mut dyn ManagedWorktreeHelper,
) -> Result<(), ManagedWorktreeRemoverError> {
    let token = removal_token(target_path);
    let (Some(token), true, true) = (token, target_path.is_absolute(), is_digest(expected_digest)) else {
        return Err(remover_error(ManagedWorktreeRemovalFailure::InvalidInput));
    };
    let parent = target_path.parent().map(Path::to_path_buf).unwrap_or_default();
    let result = helper.finalize_manifest(&parent, &token, expected_digest);
    if result.code == Some(0) && result.stdout.is_empty() && result.stderr.is_empty() {
        return Ok(());
    }
    Err(remover_error(failure_from_native(&result)))
}

/// `managedWorktreeSessionHasMembers(sessionId)`: whether any process still runs in the POSIX
/// session, including job-control background groups.
pub fn managed_worktree_session_has_members(session_id: i64) -> Result<bool, ManagedWorktreeRemoverError> {
    if session_id <= 0 || session_id > MAX_SAFE_INTEGER {
        return Err(remover_error(ManagedWorktreeRemovalFailure::InvalidInput));
    }
    let result = native::audit_session(&session_id.to_string());
    match (result.code, result.stdout.as_str(), result.stderr.is_empty()) {
        (Some(0), "active\n", true) => Ok(true),
        (Some(0), "empty\n", true) => Ok(false),
        _ => Err(remover_error(ManagedWorktreeRemovalFailure::IoFailed)),
    }
}

/// `identity.authorize(scannedPath, manifestDigest)` for [`remove_managed_worktree_directory`].
pub type ManagedWorktreeAuthorize<'a> = dyn Fn(&Path, &str) -> Result<(), String> + 'a;

/// `identity.authorize` for [`remove_managed_worktree_directory_with`].
pub type ManagedWorktreeAuthorizeMut<'a, E> = dyn FnMut(&Path, &str) -> Result<(), E> + 'a;

/// `removeManagedWorktreeDirectory(identity)`: scan, authorize, isolate, remove, finalize.
///
/// `authorize` is TS `identity.authorize(scannedPath, manifestDigest)`, which durably records the
/// digest in the deletion journal before any deletion. A rejection restores the quarantine; this
/// signature reports it as `io_failed` — use [`remove_managed_worktree_directory_with`] to receive
/// the rejection itself, as TS does.
pub fn remove_managed_worktree_directory(
    identity: &ManagedWorktreeDirectoryIdentity,
    authorize: Option<&ManagedWorktreeAuthorize<'_>>,
) -> Result<(), ManagedWorktreeRemoverError> {
    let mut authorize_mut = authorize.map(|authorize| move |path: &Path, digest: &str| authorize(path, digest));
    let authorize_dyn: Option<&mut ManagedWorktreeAuthorizeMut<'_, String>> =
        authorize_mut.as_mut().map(|authorize| authorize as &mut ManagedWorktreeAuthorizeMut<'_, String>);
    remove_managed_worktree_directory_with(identity, authorize_dyn).map_err(|error| match error {
        ManagedWorktreeRemoveDirectoryError::Remover(error) => error,
        ManagedWorktreeRemoveDirectoryError::Authorization(_) => remover_error(ManagedWorktreeRemovalFailure::IoFailed),
    })
}

/// [`remove_managed_worktree_directory`] that returns the authorization rejection unchanged.
pub fn remove_managed_worktree_directory_with<E>(
    identity: &ManagedWorktreeDirectoryIdentity,
    authorize: Option<&mut ManagedWorktreeAuthorizeMut<'_, E>>,
) -> Result<(), ManagedWorktreeRemoveDirectoryError<E>> {
    remove_managed_worktree_directory_with_helper(identity, authorize, &mut InProcessHelper)
}

/// [`remove_managed_worktree_directory_with`] over `helper`.
pub fn remove_managed_worktree_directory_with_helper<E>(
    identity: &ManagedWorktreeDirectoryIdentity,
    mut authorize: Option<&mut ManagedWorktreeAuthorizeMut<'_, E>>,
    helper: &mut dyn ManagedWorktreeHelper,
) -> Result<(), ManagedWorktreeRemoveDirectoryError<E>> {
    let token = removal_token(&identity.path);
    let name = identity.path.file_name();
    let invalid = !identity.path.is_absolute()
        || token.is_none()
        || !(0..=MAX_SAFE_INTEGER).contains(&identity.device)
        || !(0..=MAX_SAFE_INTEGER).contains(&identity.inode)
        || identity.authorized_manifest_digest.as_deref().is_some_and(|digest| !is_digest(digest));
    let (Some(token), Some(name_text), false) = (token, name.and_then(OsStr::to_str), invalid) else {
        return Err(remover_error(ManagedWorktreeRemovalFailure::InvalidInput).into());
    };
    let parent = identity.path.parent().unwrap_or_else(|| Path::new("/")).to_path_buf();
    let expected_authorization_name = format!(".aiden-authorizing-{token}");
    let mut ready_digest: Option<String> = None;
    let mut rejection: Option<ManagedWorktreeRemoveDirectoryError<E>> = None;
    let request = HelperRemove {
        parent: &parent,
        name: name_text,
        device: identity.device,
        inode: identity.inode,
        manifest_mode: if identity.authorized_manifest_digest.is_some() { "resume" } else { "fresh" },
    };
    let result = helper.remove(&request, &mut |isolated, digest| {
        if isolated != expected_authorization_name || !is_digest(digest) {
            rejection = Some(remover_error(ManagedWorktreeRemovalFailure::IoFailed).into());
            return "abort\n".to_owned();
        }
        ready_digest = Some(digest.to_owned());
        match identity.authorized_manifest_digest.as_deref() {
            Some(authorized) if authorized != digest => {
                rejection = Some(remover_error(ManagedWorktreeRemovalFailure::MutationDetected).into());
                "abort\n".to_owned()
            }
            Some(_) => format!("resume:{digest}\n"),
            None => {
                let scanned = parent.join(isolated);
                match authorize.as_mut().map(|authorize| authorize(&scanned, digest)) {
                    Some(Err(error)) => {
                        rejection = Some(ManagedWorktreeRemoveDirectoryError::Authorization(error));
                        "abort\n".to_owned()
                    }
                    _ => "continue\n".to_owned(),
                }
            }
        }
    });
    if let Some(rejection) = rejection {
        return Err(rejection);
    }
    if result.code == Some(0)
        && let Some(scanned) = ready_digest
    {
        let authorized = identity.authorized_manifest_digest.clone().unwrap_or(scanned);
        return finalize_managed_worktree_removal_manifest_with_helper(&identity.path, &authorized, helper)
            .map_err(Into::into);
    }
    let failure = ManagedWorktreeRemovalFailure::from_wire(result.stderr.trim())
        .unwrap_or(ManagedWorktreeRemovalFailure::IoFailed);
    Err(remover_error(failure).into())
}

/// The in-process `aiden-worktree-remover` helper (`native/worktree-remover/main.c`): same
/// arguments, exit codes, stdout and stderr.
#[doc(hidden)]
pub mod native {
    use super::*;

    /// What a test pause does next (the helper either continues after `<marker>.continue`, or the
    /// test SIGKILLs it).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum PauseAction {
        /// Continue normally.
        Continue,
        /// Fail with `io_failed` (`AIDEN_REMOVER_TEST_FAIL_BEFORE_MANIFEST_UNLINK`).
        Fail,
        /// Stop immediately without any restoration, like a SIGKILL.
        Kill,
    }

    type PauseHook = Box<dyn FnMut(&str, &str) -> PauseAction>;

    thread_local! {
        static PAUSE: RefCell<Option<PauseHook>> = RefCell::new(None);
    }

    struct Reset;

    impl Drop for Reset {
        fn drop(&mut self) {
            PAUSE.with(|hook| hook.borrow_mut().take());
        }
    }

    /// Runs `run` with `hook(pause_name, entry_name)` called at each helper test pause on this
    /// thread. `pause_name` is the helper's environment name (for example
    /// `AIDEN_REMOVER_TEST_PAUSE_AFTER_SCAN`); `entry_name` is the entry for the named pauses
    /// (`..._AFTER_DIRECTORY_ISOLATION`, `..._BEFORE_ISOLATED_CAPTURE`, `..._AFTER_UNLINK`) and
    /// empty otherwise.
    pub fn with_pauses<R>(hook: impl FnMut(&str, &str) -> PauseAction + 'static, run: impl FnOnce() -> R) -> R {
        PAUSE.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
        let _reset = Reset;
        run()
    }

    pub(super) fn pausing() -> bool {
        PAUSE.with(|slot| slot.borrow().is_some())
    }

    pub(super) fn pause(name: &str, entry: &[u8]) -> Step {
        let hook = PAUSE.with(|slot| slot.borrow_mut().take());
        let Some(mut hook) = hook else {
            return Ok(());
        };
        let action = hook(name, &String::from_utf8_lossy(entry));
        PAUSE.with(|slot| {
            let mut slot = slot.borrow_mut();
            if slot.is_none() {
                *slot = Some(hook);
            }
        });
        match action {
            PauseAction::Continue => Ok(()),
            PauseAction::Fail => Err(Exit::Io),
            PauseAction::Kill => Err(Exit::Crashed),
        }
    }

    /// The helper's process result: exit code (`None` when killed), stdout and stderr.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct NativeResult {
        /// Exit code; `None` when a test pause killed the helper.
        pub code: Option<i32>,
        /// Standard output.
        pub stdout: String,
        /// Standard error.
        pub stderr: String,
    }

    impl NativeResult {
        pub(crate) fn exit(exit: Exit, stderr: &str) -> Self {
            match exit.code() {
                None => Self { code: None, stdout: String::new(), stderr: String::new() },
                code => Self { code, stdout: String::new(), stderr: stderr.to_owned() },
            }
        }
    }

    /// `aiden-worktree-remover remove --parent <parent> --name <name> --device <d> --inode <i>
    /// --manifest-mode fresh|resume`. `respond(isolated_name, manifest_digest)` is the parent's
    /// answer to `ready:<isolated>:<digest>` (one stdin line such as `continue\n`).
    pub fn remove(
        parent: &OsStr,
        name: &OsStr,
        device: &str,
        inode: &str,
        manifest_mode: &str,
        respond: impl FnMut(&str, &str) -> String,
    ) -> NativeResult {
        let mut remover = Remover::default();
        remover.remove(parent, name, device, inode, manifest_mode, respond)
    }

    /// `aiden-worktree-remover finalize-manifest --parent <parent> --token <t> --digest <d>`.
    pub fn finalize_manifest(parent: &OsStr, token: &str, digest: &str) -> NativeResult {
        if !parent.as_bytes().starts_with(b"/") || !valid_token(token.as_bytes()) || !is_digest(digest) {
            return NativeResult::exit(Exit::Invalid, "invalid_input\n");
        }
        let names = ManifestNames::new(token);
        let Ok(parent_fd) = rfs::open(parent, DIR_FLAGS, Mode::empty()) else {
            return NativeResult::exit(Exit::Io, "io_failed\n");
        };
        let code = finalize(&parent_fd, &names, None, digest);
        match code {
            Ok(()) => NativeResult { code: Some(0), stdout: String::new(), stderr: String::new() },
            Err(exit) => NativeResult::exit(exit, exit.stderr()),
        }
    }

    /// `aiden-worktree-remover audit-session <sid>`.
    pub fn audit_session(session: &str) -> NativeResult {
        audit_session_with_mounts(session, None)
    }

    /// [`audit_session`] with the test-only `AIDEN_REMOVER_TEST_MOUNTS` override (Linux).
    pub fn audit_session_with_mounts(session: &str, mounts: Option<&Path>) -> NativeResult {
        let Some(requested) = parse_uint64(session).filter(|value| *value > 0 && *value <= i32::MAX as u64) else {
            return NativeResult::exit(Exit::Invalid, "");
        };
        let Ok(expected) = i32::try_from(requested) else {
            return NativeResult::exit(Exit::Invalid, "");
        };
        match session_found(expected, mounts) {
            Ok(found) => NativeResult {
                code: Some(0),
                stdout: if found { "active\n" } else { "empty\n" }.to_owned(),
                stderr: String::new(),
            },
            Err(exit) => NativeResult::exit(exit, ""),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The helper.

const MAX_ENTRIES: usize = 200_000;
const MAX_DEPTH: usize = 128;
const NAME_MAX: usize = 255;
const QUARANTINE_PREFIX: &str = ".aiden-removing-";
const AUTHORIZATION_PREFIX: &str = ".aiden-authorizing-";
const MANIFEST_PREFIX: &str = ".aiden-removal-manifest-";
const ISOLATION_PREFIX: &[u8] = b".aiden-isolated-";
const CAPTURE_PREFIX: &str = ".aiden-capture-";
const MANIFEST_MAGIC: &[u8] = b"AIDEN-WORKTREE-MANIFEST-1\n";
const MAX_CAPTURE_ATTEMPTS: usize = 32;
const S_IFMT: u64 = 0o170_000;
const S_IFDIR: u64 = 0o040_000;
const S_IFREG: u64 = 0o100_000;
const S_IFLNK: u64 = 0o120_000;

const DIR_FLAGS: OFlags = OFlags::RDONLY.union(OFlags::DIRECTORY).union(OFlags::NOFOLLOW).union(OFlags::CLOEXEC);
const READ_FLAGS: OFlags = OFlags::RDONLY.union(OFlags::NOFOLLOW).union(OFlags::CLOEXEC);

/// The helper's exit codes; `Crashed` is a test pause that killed it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Exit {
    IdentityChanged,
    Mutation,
    Io,
    Aborted,
    Invalid,
    Crashed,
}

impl Exit {
    fn code(self) -> Option<i32> {
        match self {
            Self::IdentityChanged => Some(20),
            Self::Mutation => Some(21),
            Self::Io => Some(22),
            Self::Aborted => Some(23),
            Self::Invalid => Some(64),
            Self::Crashed => None,
        }
    }

    fn stderr(self) -> &'static str {
        match self {
            Self::IdentityChanged => "identity_changed\n",
            Self::Mutation => "mutation_detected\n",
            Self::Io => "io_failed\n",
            Self::Invalid => "invalid_input\n",
            Self::Aborted | Self::Crashed => "",
        }
    }
}

type Step<T = ()> = Result<T, Exit>;

fn osname(bytes: &[u8]) -> &OsStr {
    OsStr::from_bytes(bytes)
}

/// The identity fields the helper compares and serializes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Ident {
    dev: u64,
    ino: u64,
    mode: u64,
    size: u64,
    mtime: (i64, i64),
    ctime: (i64, i64),
}

impl Ident {
    #[allow(clippy::cast_sign_loss, reason = "the helper serializes (uint64_t)st_size")]
    fn of(stat: &Stat) -> Self {
        Self {
            dev: stat_device(stat),
            ino: stat_inode(stat),
            mode: u64::from(stat_mode(stat)),
            size: stat.st_size as u64,
            mtime: stat_mtime(stat),
            ctime: stat_ctime(stat),
        }
    }

    fn kind(&self) -> u64 {
        self.mode & S_IFMT
    }

    fn is_dir(&self) -> bool {
        self.kind() == S_IFDIR
    }
}

fn same_entry_identity(left: &Ident, right: &Ident) -> bool {
    left.dev == right.dev
        && left.ino == right.ino
        && left.kind() == right.kind()
        && left.size == right.size
        && left.mtime == right.mtime
        && left.ctime == right.ctime
}

fn same_directory_identity(left: &Ident, right: &Ident) -> bool {
    left.is_dir() && right.is_dir() && left.dev == right.dev && left.ino == right.ino && left.mode == right.mode
}

fn same_object_identity(left: &Ident, right: &Ident) -> bool {
    left.dev == right.dev
        && left.ino == right.ino
        && left.mode == right.mode
        && left.size == right.size
        && left.mtime == right.mtime
}

fn same_resumable_entry_identity(expected: &Ident, current: &Ident) -> bool {
    if !expected.is_dir() {
        return same_entry_identity(expected, current);
    }
    current.is_dir() && expected.dev == current.dev && expected.ino == current.ino && expected.mode == current.mode
}

type IdentityMatcher = fn(&Ident, &Ident) -> bool;

#[derive(Debug, Clone)]
struct Entry {
    name: Vec<u8>,
    identity: Ident,
    children: Option<Vec<Entry>>,
}

fn same_entries(left: &[Entry], right: &[Entry]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .all(|(left, right)| left.name == right.name && same_entry_identity(&left.identity, &right.identity))
}

fn statat(directory: &OwnedFd, name: &[u8]) -> Result<Stat, Errno> {
    rfs::statat(directory, osname(name), AtFlags::SYMLINK_NOFOLLOW)
}

fn ident_at(directory: &OwnedFd, name: &[u8]) -> Result<Ident, Errno> {
    statat(directory, name).map(|stat| Ident::of(&stat))
}

fn sync(fd: &OwnedFd) -> bool {
    rfs::fsync(fd).is_ok()
}

fn rename_excl(directory: &OwnedFd, from: &[u8], to: &[u8]) -> Result<(), Errno> {
    rfs::renameat_with(directory, osname(from), directory, osname(to), RenameFlags::NOREPLACE)
}

fn open_dir_at(directory: &OwnedFd, name: &[u8]) -> Result<OwnedFd, Errno> {
    rfs::openat(directory, osname(name), DIR_FLAGS, Mode::empty())
}

fn sha_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The helper's `parse_uint64`: digits only, no sign or space, no overflow.
fn parse_uint64(value: &str) -> Option<u64> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value.parse().ok()
}

fn valid_name(name: &[u8]) -> bool {
    !name.is_empty() && name != b"." && name != b".." && !name.contains(&b'/')
}

struct ManifestNames {
    manifest: Vec<u8>,
    finalizing: Vec<u8>,
    deleting: Vec<u8>,
}

impl ManifestNames {
    fn new(token: &str) -> Self {
        let manifest = format!("{MANIFEST_PREFIX}{token}");
        Self {
            finalizing: format!("{manifest}.finalizing").into_bytes(),
            deleting: format!("{manifest}.deleting").into_bytes(),
            manifest: manifest.into_bytes(),
        }
    }

    fn valid(&self) -> bool {
        self.manifest.len() <= NAME_MAX && self.finalizing.len() <= NAME_MAX && self.deleting.len() <= NAME_MAX
    }

    fn stages(&self) -> [&[u8]; 3] {
        [&self.manifest, &self.finalizing, &self.deleting]
    }
}

/// Reads exactly `length` bytes from `file` from the current position to the end and hashes
/// everything from offset 0 (the helper's `sha256_manifest`).
fn sha256_file(file: &mut File) -> Option<String> {
    use std::io::{Seek, SeekFrom};
    file.seek(SeekFrom::Start(0)).ok()?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; 64 * 1024];
    loop {
        match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => hasher.update(&buffer[..count]),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
    Some(sha_hex(&hasher.finalize()))
}

fn manifest_owner_ok(stat: &Stat) -> bool {
    stat.st_uid == rustix::process::geteuid().as_raw() && stat_mode(stat) & 0o077 == 0
}

fn write_identity(buffer: &mut Vec<u8>, identity: &Ident) {
    #[allow(clippy::cast_sign_loss, reason = "the helper serializes (uint64_t)(int64_t) timestamps")]
    let values = [
        identity.dev,
        identity.ino,
        identity.mode,
        identity.size,
        identity.mtime.0 as u64,
        identity.mtime.1 as u64,
        identity.ctime.0 as u64,
        identity.ctime.1 as u64,
    ];
    for value in values {
        buffer.extend_from_slice(&value.to_be_bytes());
    }
}

fn write_entries(buffer: &mut Vec<u8>, entries: &[Entry]) -> bool {
    buffer.extend_from_slice(&(entries.len() as u64).to_be_bytes());
    for entry in entries {
        if entry.name.is_empty() || entry.name.len() > NAME_MAX {
            return false;
        }
        buffer.extend_from_slice(&(entry.name.len() as u64).to_be_bytes());
        buffer.extend_from_slice(&entry.name);
        write_identity(buffer, &entry.identity);
        buffer.extend_from_slice(&u64::from(entry.children.is_some()).to_be_bytes());
        if let Some(children) = &entry.children
            && !write_entries(buffer, children)
        {
            return false;
        }
    }
    true
}

struct ManifestReader<'a> {
    bytes: &'a [u8],
}

impl ManifestReader<'_> {
    fn take(&mut self, length: usize) -> Option<&[u8]> {
        if self.bytes.len() < length {
            return None;
        }
        let (head, tail) = self.bytes.split_at(length);
        self.bytes = tail;
        Some(head)
    }

    fn u64(&mut self) -> Option<u64> {
        let bytes: [u8; 8] = self.take(8)?.try_into().ok()?;
        Some(u64::from_be_bytes(bytes))
    }
}

/// Whether a serialized identity round-trips through the platform's `stat` field types.
fn identity_fits(device: u64, mode: u64) -> bool {
    let mode_fits = rfs::RawMode::try_from(mode).is_ok();
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "dev_t is i32 on Apple")]
    let device_fits = i64::from(device as i32) as u64 == device;
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    let device_fits = {
        let _ = device;
        true
    };
    mode_fits && device_fits
}

#[allow(clippy::cast_possible_wrap, reason = "the helper reads (int64_t) timestamps")]
fn read_identity(reader: &mut ManifestReader<'_>) -> Option<Ident> {
    let dev = reader.u64()?;
    let ino = reader.u64()?;
    let mode = reader.u64()?;
    let size = reader.u64()?;
    let mtime = (reader.u64()? as i64, reader.u64()?);
    let ctime = (reader.u64()? as i64, reader.u64()?);
    if !identity_fits(dev, mode) || mtime.1 > 999_999_999 || ctime.1 > 999_999_999 {
        return None;
    }
    Some(Ident { dev, ino, mode, size, mtime: (mtime.0, mtime.1 as i64), ctime: (ctime.0, ctime.1 as i64) })
}

#[derive(Default)]
struct Remover {
    total_entries: usize,
}

impl Remover {
    fn read_manifest_entries(&mut self, reader: &mut ManifestReader<'_>, depth: usize) -> Option<Vec<Entry>> {
        if depth > MAX_DEPTH {
            return None;
        }
        let count = usize::try_from(reader.u64()?).ok()?;
        if count > MAX_ENTRIES || self.total_entries > MAX_ENTRIES - count {
            return None;
        }
        self.total_entries += count;
        let mut items: Vec<Entry> = Vec::with_capacity(count.min(1024));
        for _ in 0..count {
            let length = usize::try_from(reader.u64()?).ok()?;
            if length == 0 || length > NAME_MAX {
                return None;
            }
            let name = reader.take(length)?.to_vec();
            if name.contains(&0) || name == b"." || name == b".." || name.contains(&b'/') {
                return None;
            }
            let identity = read_identity(reader)?;
            let has_children = reader.u64()?;
            if has_children > 1
                || !matches!(identity.kind(), S_IFDIR | S_IFREG | S_IFLNK)
                || (has_children == 1) != identity.is_dir()
                || items.last().is_some_and(|previous| previous.name >= name)
            {
                return None;
            }
            let children = if has_children == 1 { Some(self.read_manifest_entries(reader, depth + 1)?) } else { None };
            items.push(Entry { name, identity, children });
        }
        Some(items)
    }

    fn read_entries(&mut self, directory: &OwnedFd, root_device: u64) -> Step<Vec<Entry>> {
        let mut reader = rfs::Dir::read_from(directory).map_err(|_| Exit::Io)?;
        let mut items = Vec::new();
        while let Some(entry) = reader.read() {
            let entry = entry.map_err(|_| Exit::Io)?;
            let name = entry.file_name().to_bytes();
            if name == b"." || name == b".." {
                continue;
            }
            if name.len() > NAME_MAX {
                return Err(Exit::Mutation);
            }
            self.total_entries += 1;
            if self.total_entries > MAX_ENTRIES {
                return Err(Exit::Mutation);
            }
            let identity = match ident_at(directory, name) {
                Ok(identity) => identity,
                Err(Errno::NOENT) => return Err(Exit::Mutation),
                Err(_) => return Err(Exit::Io),
            };
            if identity.dev != root_device || !matches!(identity.kind(), S_IFDIR | S_IFREG | S_IFLNK) {
                return Err(Exit::Mutation);
            }
            items.push(Entry { name: name.to_vec(), identity, children: None });
        }
        items.sort_by(|left, right| left.name.cmp(&right.name));
        Ok(items)
    }

    fn stable_entries(&mut self, directory: &OwnedFd, root_device: u64) -> Step<Vec<Entry>> {
        let first = self.read_entries(directory, root_device)?;
        let second = self.read_entries(directory, root_device)?;
        if !same_entries(&first, &second) {
            return Err(Exit::Mutation);
        }
        Ok(first)
    }

    /// Capture the complete directory tree before asking the parent process to authorize deletion.
    fn snapshot_tree(&mut self, directory: &OwnedFd, root_device: u64, depth: usize) -> Step<Vec<Entry>> {
        if depth > MAX_DEPTH {
            return Err(Exit::Mutation);
        }
        let mut entries = self.stable_entries(directory, root_device)?;
        for entry in &mut entries {
            if !entry.identity.is_dir() {
                continue;
            }
            let child = match open_dir_at(directory, &entry.name) {
                Ok(child) => child,
                Err(Errno::LOOP | Errno::NOENT) => return Err(Exit::Mutation),
                Err(_) => return Err(Exit::Io),
            };
            if !rfs::fstat(&child).is_ok_and(|stat| same_entry_identity(&entry.identity, &Ident::of(&stat))) {
                return Err(Exit::Mutation);
            }
            entry.children = Some(self.snapshot_tree(&child, root_device, depth + 1)?);
            drop(child);
            if !ident_at(directory, &entry.name).is_ok_and(|current| same_entry_identity(&entry.identity, &current)) {
                return Err(Exit::Mutation);
            }
        }
        let verification = self.stable_entries(directory, root_device)?;
        if !same_entries(&entries, &verification) {
            return Err(Exit::Mutation);
        }
        Ok(entries)
    }

    fn load_manifest(&mut self, parent: &OwnedFd, manifest: &[u8], target: &Ident) -> Step<(Vec<Entry>, String)> {
        let fd = match rfs::openat(parent, osname(manifest), READ_FLAGS, Mode::empty()) {
            Ok(fd) => fd,
            Err(Errno::NOENT) => return Err(Exit::Invalid),
            Err(_) => return Err(Exit::Io),
        };
        self.total_entries = 0;
        let mut file = File::from(fd);
        let valid_owner = rfs::fstat(&file)
            .is_ok_and(|stat| file_type(&stat) == rfs::FileType::RegularFile && manifest_owner_ok(&stat));
        let mut bytes = Vec::new();
        if !valid_owner || file.read_to_end(&mut bytes).is_err() {
            return Err(Exit::Mutation);
        }
        let mut reader = ManifestReader { bytes: &bytes };
        let header_ok = reader.take(MANIFEST_MAGIC.len()) == Some(MANIFEST_MAGIC)
            && reader.u64() == Some(target.dev)
            && reader.u64() == Some(target.ino);
        let entries = if header_ok { self.read_manifest_entries(&mut reader, 0) } else { None };
        let Some(entries) = entries.filter(|_| reader.bytes.is_empty()) else {
            return Err(Exit::Mutation);
        };
        let digest = sha256_file(&mut file).ok_or(Exit::Mutation)?;
        Ok((entries, digest))
    }

    #[allow(clippy::too_many_arguments, reason = "mirrors the helper's validate_manifest_subset")]
    fn validate_manifest_subset(
        &mut self,
        directory: &OwnedFd,
        root_device: u64,
        depth: usize,
        manifest: &[Entry],
        digest: &str,
        parent_binding: &[u8; 32],
        resume_authorized: bool,
    ) -> Step {
        if depth > MAX_DEPTH {
            return Err(Exit::Mutation);
        }
        let current = self.stable_entries(directory, root_device)?;
        let mut seen = vec![false; current.len()];
        let find = |name: &[u8]| current.binary_search_by(|entry| entry.name.as_slice().cmp(name)).ok();
        for entry in manifest {
            if entry.name.starts_with(ISOLATION_PREFIX) {
                return Err(Exit::Mutation);
            }
            let (child_binding, isolated_name) = entry_binding(digest, parent_binding, entry);
            let original = find(&entry.name);
            let isolated = find(&isolated_name);
            let index = match (original, isolated) {
                (Some(_), Some(_)) => return Err(Exit::Mutation),
                (None, None) if resume_authorized => continue,
                (None, None) => return Err(Exit::Mutation),
                (Some(index), None) | (None, Some(index)) => index,
            };
            if seen[index] {
                return Err(Exit::Mutation);
            }
            seen[index] = true;
            let current_identity = current[index].identity;
            let matches = if isolated.is_some() {
                if entry.identity.is_dir() {
                    same_directory_identity(&entry.identity, &current_identity)
                } else {
                    same_object_identity(&entry.identity, &current_identity)
                }
            } else if resume_authorized {
                same_resumable_entry_identity(&entry.identity, &current_identity)
            } else {
                same_entry_identity(&entry.identity, &current_identity)
            };
            if !matches {
                return Err(Exit::Mutation);
            }
            if current_identity.is_dir() {
                let current_name = if isolated.is_some() { &isolated_name } else { &entry.name };
                let child = match open_dir_at(directory, current_name) {
                    Ok(child) => child,
                    Err(Errno::LOOP | Errno::NOENT) => return Err(Exit::Mutation),
                    Err(_) => return Err(Exit::Io),
                };
                let same =
                    rfs::fstat(&child).is_ok_and(|stat| same_directory_identity(&current_identity, &Ident::of(&stat)));
                let Some(children) = entry.children.as_deref().filter(|_| same) else {
                    return Err(Exit::Mutation);
                };
                self.validate_manifest_subset(
                    &child,
                    root_device,
                    depth + 1,
                    children,
                    digest,
                    &child_binding,
                    resume_authorized,
                )?;
            }
        }
        if seen.iter().any(|seen| !seen) {
            return Err(Exit::Mutation);
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments, reason = "mirrors the helper's remove_contents")]
    fn remove_contents(
        &mut self,
        directory: &OwnedFd,
        root_device: u64,
        depth: usize,
        entries: &[Entry],
        resume_authorized: bool,
        digest: &str,
        parent_binding: &[u8; 32],
    ) -> Step {
        if depth > MAX_DEPTH {
            return Err(Exit::Mutation);
        }
        for (index, entry) in entries.iter().enumerate() {
            let (child_binding, isolated_name) = entry_binding(digest, parent_binding, entry);
            let original = ident_at(directory, &entry.name);
            let isolated = ident_at(directory, &isolated_name);
            if matches!(original, Err(error) if error != Errno::NOENT)
                || matches!(isolated, Err(error) if error != Errno::NOENT)
            {
                return Err(Exit::Io);
            }
            let current = match (original, isolated) {
                (Ok(_), Ok(_)) => return Err(Exit::Mutation),
                (Err(_), Err(_)) if resume_authorized => continue,
                (Err(_), Err(_)) => return Err(Exit::Mutation),
                (Ok(current), Err(_)) | (Err(_), Ok(current)) => current,
            };
            let already_isolated = isolated.is_ok();
            let matches = if already_isolated {
                if entry.identity.is_dir() {
                    same_directory_identity(&entry.identity, &current)
                } else {
                    same_object_identity(&entry.identity, &current)
                }
            } else if resume_authorized {
                same_resumable_entry_identity(&entry.identity, &current)
            } else {
                same_entry_identity(&entry.identity, &current)
            };
            if !matches || (already_isolated && !resume_authorized) {
                return Err(Exit::Mutation);
            }
            let captured_identity = if already_isolated {
                current
            } else {
                let expected = if resume_authorized && current.is_dir() { current } else { entry.identity };
                let pause_name =
                    (depth == 0 && index == 0).then_some("AIDEN_REMOVER_TEST_PAUSE_BEFORE_ENTRY_ISOLATION");
                isolate_entry(directory, &entry.name, &expected, pause_name, &isolated_name)?
            };
            let restore = |code: Exit| {
                if code != Exit::Crashed {
                    let _restored = rename_excl(directory, &isolated_name, &entry.name);
                }
                Err(code)
            };

            if current.is_dir() {
                let child = match open_dir_at(directory, &isolated_name) {
                    Ok(child) => child,
                    Err(Errno::LOOP | Errno::NOENT) => return restore(Exit::Mutation),
                    Err(_) => return restore(Exit::Io),
                };
                if !rfs::fstat(&child).is_ok_and(|stat| same_directory_identity(&captured_identity, &Ident::of(&stat)))
                {
                    return restore(Exit::Mutation);
                }
                let Some(children) = entry.children.as_deref() else {
                    return restore(Exit::Mutation);
                };
                native::pause("AIDEN_REMOVER_TEST_PAUSE_AFTER_DIRECTORY_ISOLATION", &entry.name)?;
                if let Err(code) = self.remove_contents(
                    &child,
                    root_device,
                    depth + 1,
                    children,
                    resume_authorized,
                    digest,
                    &child_binding,
                ) {
                    return restore(code);
                }
                drop(child);
                let Ok(current) = ident_at(directory, &isolated_name) else {
                    return restore(Exit::Mutation);
                };
                if !same_directory_identity(&captured_identity, &current) {
                    return restore(Exit::Mutation);
                }
                if let Err(code) = delete_validated_entry(
                    directory,
                    &isolated_name,
                    &current,
                    same_directory_identity,
                    Some(("AIDEN_REMOVER_TEST_PAUSE_BEFORE_ISOLATED_CAPTURE", &entry.name)),
                    AtFlags::REMOVEDIR,
                ) {
                    return restore(code);
                }
            } else {
                let Ok(current) = ident_at(directory, &isolated_name) else {
                    return restore(Exit::Mutation);
                };
                if !same_entry_identity(&captured_identity, &current) {
                    return restore(Exit::Mutation);
                }
                if let Err(code) = delete_validated_entry(
                    directory,
                    &isolated_name,
                    &current,
                    same_object_identity,
                    Some(("AIDEN_REMOVER_TEST_PAUSE_BEFORE_ISOLATED_CAPTURE", &entry.name)),
                    AtFlags::empty(),
                ) {
                    return restore(code);
                }
                if native::pausing() {
                    if !sync(directory) {
                        return Err(Exit::Io);
                    }
                    native::pause("AIDEN_REMOVER_TEST_PAUSE_AFTER_UNLINK", &entry.name)?;
                }
            }
        }
        let remaining = self.read_entries(directory, root_device)?;
        if !remaining.is_empty() {
            return Err(Exit::Mutation);
        }
        if sync(directory) { Ok(()) } else { Err(Exit::Io) }
    }

    fn remove(
        &mut self,
        parent: &OsStr,
        name: &OsStr,
        device: &str,
        inode: &str,
        manifest_mode: &str,
        respond: impl FnMut(&str, &str) -> String,
    ) -> native::NativeResult {
        let invalid = || native::NativeResult::exit(Exit::Invalid, "invalid_input\n");
        if !matches!(manifest_mode, "fresh" | "resume")
            || !parent.as_bytes().starts_with(b"/")
            || !valid_name(name.as_bytes())
        {
            return invalid();
        }
        let input_name = name.as_bytes();
        let (token, requires_rename) = if let Some(token) = input_name.strip_prefix(QUARANTINE_PREFIX.as_bytes()) {
            (token, true)
        } else if let Some(token) = input_name.strip_prefix(AUTHORIZATION_PREFIX.as_bytes()) {
            (token, false)
        } else {
            return invalid();
        };
        let Some(token) = std::str::from_utf8(token).ok().filter(|token| valid_token(token.as_bytes())) else {
            return invalid();
        };
        let quarantine_name = format!("{QUARANTINE_PREFIX}{token}").into_bytes();
        let authorization_name = format!("{AUTHORIZATION_PREFIX}{token}").into_bytes();
        let names = ManifestNames::new(token);
        if quarantine_name.len() > NAME_MAX || authorization_name.len() > NAME_MAX || !names.valid() {
            return invalid();
        }
        let (Some(expected_device), Some(expected_inode)) = (parse_uint64(device), parse_uint64(inode)) else {
            return invalid();
        };
        let Ok(parent_fd) = rfs::open(parent, DIR_FLAGS, Mode::empty()) else {
            return native::NativeResult::exit(Exit::Io, "io_failed\n");
        };
        let code = self.remove_held(
            &parent_fd,
            &quarantine_name,
            &authorization_name,
            &names,
            requires_rename,
            (expected_device, expected_inode),
            manifest_mode == "resume",
            respond,
        );
        match code {
            Ok(()) => native::NativeResult { code: Some(0), stdout: String::new(), stderr: String::new() },
            Err(exit) => native::NativeResult::exit(exit, exit.stderr()),
        }
    }

    #[allow(clippy::too_many_arguments, reason = "mirrors the helper's main")]
    fn remove_held(
        &mut self,
        parent: &OwnedFd,
        quarantine_name: &[u8],
        authorization_name: &[u8],
        names: &ManifestNames,
        requires_rename: bool,
        expected: (u64, u64),
        manifest_resume: bool,
        respond: impl FnMut(&str, &str) -> String,
    ) -> Step {
        let restore_root = || -> Step {
            match rename_excl(parent, authorization_name, quarantine_name) {
                Ok(()) => {}
                Err(Errno::EXIST | Errno::NOENT) => return Err(Exit::IdentityChanged),
                Err(_) => return Err(Exit::Io),
            }
            if sync(parent) { Ok(()) } else { Err(Exit::Io) }
        };
        if requires_rename {
            native::pause("AIDEN_REMOVER_TEST_PAUSE_BEFORE_ROOT", b"")?;
            match rename_excl(parent, quarantine_name, authorization_name) {
                Ok(()) => {}
                Err(Errno::NOENT | Errno::EXIST) => return Err(Exit::IdentityChanged),
                Err(_) => return Err(Exit::Io),
            }
        }
        let target = match open_dir_at(parent, authorization_name) {
            Ok(target) => target,
            Err(error) => {
                if requires_rename {
                    let _restored = restore_root();
                }
                return Err(if matches!(error, Errno::LOOP | Errno::NOENT) { Exit::IdentityChanged } else { Exit::Io });
            }
        };
        let target_identity = match rfs::fstat(&target) {
            Ok(stat) if Ident::of(&stat).is_dir() && (stat_device(&stat), stat_inode(&stat)) == expected => {
                Ident::of(&stat)
            }
            _ => {
                drop(target);
                if requires_rename {
                    let _restored = restore_root();
                }
                return Err(Exit::IdentityChanged);
            }
        };
        let code = self.remove_target(
            parent,
            &target,
            &target_identity,
            authorization_name,
            quarantine_name,
            names,
            manifest_resume,
            respond,
        );
        drop(target);
        match code {
            Ok(()) | Err(Exit::Crashed) => code,
            Err(Exit::Io) => {
                if statat(parent, authorization_name).is_ok() {
                    let _restored = restore_root();
                }
                code
            }
            Err(_) => {
                let _restored = restore_root();
                code
            }
        }
    }

    #[allow(clippy::too_many_arguments, reason = "mirrors the helper's main")]
    fn remove_target(
        &mut self,
        parent: &OwnedFd,
        target: &OwnedFd,
        target_identity: &Ident,
        authorization_name: &[u8],
        quarantine_name: &[u8],
        names: &ManifestNames,
        manifest_resume: bool,
        mut respond: impl FnMut(&str, &str) -> String,
    ) -> Step {
        let manifest_exists = match statat(parent, &names.manifest) {
            Ok(_) => true,
            Err(Errno::NOENT) => false,
            Err(_) => return Err(Exit::Io),
        };
        if !manifest_resume && manifest_exists {
            if rfs::unlinkat(parent, osname(&names.manifest), AtFlags::empty()).is_err() || !sync(parent) {
                return Err(Exit::Mutation);
            }
        } else if manifest_resume && !manifest_exists {
            return Err(Exit::Mutation);
        }
        let (snapshot, digest) = if manifest_resume {
            self.load_manifest(parent, &names.manifest, target_identity)?
        } else {
            self.total_entries = 0;
            let snapshot = self.snapshot_tree(target, target_identity.dev, 0)?;
            let digest = persist_manifest(parent, &names.manifest, target_identity, &snapshot)?;
            (snapshot, digest)
        };
        let manifest_stat = statat(parent, &names.manifest).map_err(|_| Exit::Mutation)?;
        if file_type(&manifest_stat) != rfs::FileType::RegularFile
            || !manifest_owner_ok(&manifest_stat)
            || stat_nlink(&manifest_stat) != 1
        {
            return Err(Exit::Mutation);
        }
        for unexpected in [&names.finalizing, &names.deleting] {
            match statat(parent, unexpected) {
                Ok(_) => return Err(Exit::Mutation),
                Err(Errno::NOENT) => {}
                Err(_) => return Err(Exit::Io),
            }
        }
        let initial_binding = root_binding(&digest);
        self.validate_manifest_subset(
            target,
            target_identity.dev,
            0,
            &snapshot,
            &digest,
            &initial_binding,
            manifest_resume,
        )?;
        native::pause("AIDEN_REMOVER_TEST_PAUSE_AFTER_SCAN", b"")?;
        let isolated = String::from_utf8_lossy(authorization_name).into_owned();
        let response = respond(&isolated, &digest);
        let resume_authorized = if response == "continue\n" {
            false
        } else if response == format!("resume:{digest}\n") {
            true
        } else if response == "abort\n" {
            return Err(Exit::Aborted);
        } else {
            return Err(Exit::Io);
        };
        self.remove_contents(target, target_identity.dev, 0, &snapshot, resume_authorized, &digest, &initial_binding)?;
        drop(snapshot);
        let held = rfs::fstat(target).map(|stat| Ident::of(&stat));
        let isolated_target = ident_at(parent, authorization_name);
        let (Ok(held), Ok(isolated_target)) = (held, isolated_target) else {
            return Err(Exit::IdentityChanged);
        };
        if !same_directory_identity(target_identity, &held) || !same_directory_identity(&held, &isolated_target) {
            return Err(Exit::IdentityChanged);
        }
        delete_validated_entry(
            parent,
            authorization_name,
            &isolated_target,
            same_directory_identity,
            Some(("AIDEN_REMOVER_TEST_PAUSE_BEFORE_ROOT_CAPTURE", b"")),
            AtFlags::REMOVEDIR,
        )?;
        match statat(parent, quarantine_name) {
            Ok(_) => return Err(Exit::IdentityChanged),
            Err(Errno::NOENT) => {}
            Err(_) => return Err(Exit::Io),
        }
        if !sync(parent) {
            return Err(Exit::Io);
        }
        native::pause("AIDEN_REMOVER_TEST_FAIL_BEFORE_MANIFEST_UNLINK", b"")?;
        finalize(parent, names, Some(&manifest_stat), &digest)
    }
}

fn entry_binding(digest: &str, parent_binding: &[u8; 32], entry: &Entry) -> ([u8; 32], Vec<u8>) {
    let mut hasher = Sha256::new();
    hasher.update(b"AIDEN-WORKTREE-ISOLATION-1");
    hasher.update(digest.as_bytes());
    hasher.update(parent_binding);
    hasher.update((entry.name.len() as u64).to_be_bytes());
    hasher.update(&entry.name);
    let mut identity = Vec::with_capacity(64);
    write_identity(&mut identity, &entry.identity);
    hasher.update(&identity);
    let binding: [u8; 32] = hasher.finalize().into();
    let mut isolated = ISOLATION_PREFIX.to_vec();
    isolated.extend_from_slice(sha_hex(&binding).as_bytes());
    (binding, isolated)
}

fn root_binding(digest: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"AIDEN-WORKTREE-ISOLATION-ROOT-1");
    hasher.update(digest.as_bytes());
    hasher.finalize().into()
}

fn persist_manifest(parent: &OwnedFd, manifest: &[u8], target: &Ident, entries: &[Entry]) -> Step<String> {
    let flags = OFlags::RDWR.union(OFlags::CREATE).union(OFlags::EXCL).union(OFlags::NOFOLLOW).union(OFlags::CLOEXEC);
    let fd = match rfs::openat(parent, osname(manifest), flags, crate::file_io::mode_bits(0o600)) {
        Ok(fd) => fd,
        Err(Errno::EXIST) => return Err(Exit::Mutation),
        Err(_) => return Err(Exit::Io),
    };
    let mut file = File::from(fd);
    let mut buffer = MANIFEST_MAGIC.to_vec();
    buffer.extend_from_slice(&target.dev.to_be_bytes());
    buffer.extend_from_slice(&target.ino.to_be_bytes());
    let digest = (write_entries(&mut buffer, entries) && file.write_all(&buffer).is_ok() && file.sync_all().is_ok())
        .then(|| sha256_file(&mut file))
        .flatten();
    drop(file);
    let Some(digest) = digest else {
        let _unlinked = rfs::unlinkat(parent, osname(manifest), AtFlags::empty());
        return Err(Exit::Io);
    };
    if sync(parent) { Ok(digest) } else { Err(Exit::Io) }
}

/// Capture the exact authorized sidecar before unlinking it (the helper's `verify_manifest_capture`).
fn verify_manifest_capture(parent: &OwnedFd, capture: &[u8], expected: Option<&Ident>, digest: &str) -> Step<Stat> {
    let fd = match rfs::openat(parent, osname(capture), READ_FLAGS, Mode::empty()) {
        Ok(fd) => fd,
        Err(Errno::LOOP | Errno::NOENT) => return Err(Exit::Mutation),
        Err(_) => return Err(Exit::Io),
    };
    let mut file = File::from(fd);
    let captured = rfs::fstat(&file).ok().filter(|stat| {
        file_type(stat) == rfs::FileType::RegularFile
            && manifest_owner_ok(stat)
            && stat_nlink(stat) == 1
            && expected.is_none_or(|expected| same_object_identity(expected, &Ident::of(stat)))
    });
    match captured {
        Some(stat) if sha256_file(&mut file).as_deref() == Some(digest) => Ok(stat),
        _ => Err(Exit::Mutation),
    }
}

fn inspect_manifest_stages(parent: &OwnedFd, names: &ManifestNames) -> Step<(Option<usize>, usize)> {
    let mut stage = None;
    let mut count = 0;
    for (index, name) in names.stages().iter().enumerate() {
        match statat(parent, name) {
            Ok(_) => {
                stage = Some(index);
                count += 1;
            }
            Err(Errno::NOENT) => {}
            Err(_) => return Err(Exit::Io),
        }
    }
    Ok((stage, count))
}

fn finalize(parent: &OwnedFd, names: &ManifestNames, expected: Option<&Stat>, digest: &str) -> Step {
    let expected_identity = expected.map(Ident::of);
    let (stage, count) = inspect_manifest_stages(parent, names)?;
    if count == 0 {
        if expected.is_some() {
            return Err(Exit::Mutation);
        }
        if !sync(parent) {
            return Err(Exit::Io);
        }
        let (_, count) = inspect_manifest_stages(parent, names)?;
        return if count == 0 { Ok(()) } else { Err(Exit::Mutation) };
    }
    let Some(mut stage) = stage.filter(|stage| count == 1 && (expected.is_none() || *stage == 0)) else {
        return Err(Exit::Mutation);
    };
    let stages = names.stages();
    let mut captured = verify_manifest_capture(
        parent,
        stages[stage],
        if stage == 0 { expected_identity.as_ref() } else { None },
        digest,
    )?;
    let advance = |from: &[u8], to: &[u8], captured: &Stat, pause: &str| -> Step<Stat> {
        native::pause(pause, b"")?;
        match rename_excl(parent, from, to) {
            Ok(()) => {}
            Err(Errno::EXIST | Errno::NOENT) => return Err(Exit::Mutation),
            Err(_) => return Err(Exit::Io),
        }
        if !sync(parent) {
            return Err(Exit::Io);
        }
        verify_manifest_capture(parent, to, Some(&Ident::of(captured)), digest)
    };
    if stage == 0 {
        captured = advance(
            &names.manifest,
            &names.finalizing,
            &captured,
            "AIDEN_REMOVER_TEST_PAUSE_BEFORE_MANIFEST_TO_FINALIZING",
        )?;
        stage = 1;
    }
    if stage == 1 {
        captured = advance(
            &names.finalizing,
            &names.deleting,
            &captured,
            "AIDEN_REMOVER_TEST_PAUSE_BEFORE_MANIFEST_TO_DELETING",
        )?;
    }
    let Ok(current) = ident_at(parent, &names.deleting) else {
        return Err(Exit::Mutation);
    };
    if !same_object_identity(&Ident::of(&captured), &current) {
        return Err(Exit::Mutation);
    }
    delete_validated_entry(
        parent,
        &names.deleting,
        &current,
        same_object_identity,
        Some(("AIDEN_REMOVER_TEST_PAUSE_BEFORE_MANIFEST_DELETE_CAPTURE", b"")),
        AtFlags::empty(),
    )?;
    match statat(parent, &names.deleting) {
        Ok(_) => return Err(Exit::Mutation),
        Err(Errno::NOENT) => {}
        Err(_) => return Err(Exit::Io),
    }
    let (_, count) = inspect_manifest_stages(parent, names)?;
    if count == 0 { Ok(()) } else { Err(Exit::Mutation) }
}

fn capture_name() -> Vec<u8> {
    format!("{CAPTURE_PREFIX}{}", uuid::Uuid::new_v4().simple()).into_bytes()
}

/// Move a validated entry to an unpredictable, process-owned name before any pathname-based
/// deletion; a replacement captured instead is restored whenever the source name is still free.
fn capture_validated_entry(
    directory: &OwnedFd,
    source: &[u8],
    expected: &Ident,
    matches: IdentityMatcher,
    pause: Option<(&str, &[u8])>,
) -> Step<Vec<u8>> {
    if let Some((pause, entry)) = pause {
        native::pause(pause, entry)?;
    }
    let mut captured = None;
    for _ in 0..MAX_CAPTURE_ATTEMPTS {
        let candidate = capture_name();
        match rename_excl(directory, source, &candidate) {
            Ok(()) => {
                captured = Some(candidate);
                break;
            }
            Err(Errno::NOENT) => return Err(Exit::Mutation),
            Err(Errno::EXIST) => {}
            Err(_) => return Err(Exit::Io),
        }
    }
    let Some(capture) = captured else {
        return Err(Exit::Io);
    };
    let restore = || {
        let _restored = rename_excl(directory, &capture, source);
        let _synced = sync(directory);
    };
    if !ident_at(directory, &capture).is_ok_and(|current| matches(expected, &current)) {
        restore();
        return Err(Exit::Mutation);
    }
    if !sync(directory) {
        restore();
        return Err(Exit::Io);
    }
    Ok(capture)
}

fn delete_validated_entry(
    directory: &OwnedFd,
    source: &[u8],
    expected: &Ident,
    matches: IdentityMatcher,
    pause: Option<(&str, &[u8])>,
    unlink_flags: AtFlags,
) -> Step {
    let capture = capture_validated_entry(directory, source, expected, matches, pause)?;
    if let Err(error) = rfs::unlinkat(directory, osname(&capture), unlink_flags) {
        let _restored = rename_excl(directory, &capture, source);
        let _synced = sync(directory);
        return Err(if matches!(error, Errno::NOENT | Errno::NOTEMPTY) { Exit::Mutation } else { Exit::Io });
    }
    if sync(directory) { Ok(()) } else { Err(Exit::Io) }
}

/// Atomically move the entry away from its attacker-controlled name before deleting it.
fn isolate_entry(
    directory: &OwnedFd,
    name: &[u8],
    expected: &Ident,
    pause: Option<&str>,
    isolated: &[u8],
) -> Step<Ident> {
    if let Some(pause) = pause {
        native::pause(pause, name)?;
    }
    match rename_excl(directory, name, isolated) {
        Ok(()) => {}
        Err(Errno::NOENT | Errno::EXIST) => return Err(Exit::Mutation),
        Err(_) => return Err(Exit::Io),
    }
    let Ok(captured) = ident_at(directory, isolated)
        .map_err(|_| ())
        .and_then(|captured| if same_object_identity(expected, &captured) { Ok(captured) } else { Err(()) })
    else {
        // RENAME_EXCL restores only if the original name is still absent.
        let _restored = rename_excl(directory, isolated, name);
        return Err(Exit::Mutation);
    };
    if sync(directory) { Ok(captured) } else { Err(Exit::Io) }
}

fn session_found(expected: i32, mounts: Option<&Path>) -> Step<bool> {
    let observe = |pid: i32| -> Step<bool> {
        let Some(pid) = rustix::process::Pid::from_raw(pid) else {
            return Ok(false);
        };
        match rustix::process::getsid(Some(pid)) {
            Ok(session) => Ok(session.as_raw_nonzero().get() == expected),
            Err(Errno::SRCH) => Ok(false),
            Err(_) => Err(Exit::Io),
        }
    };
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        let _ = mounts;
        let output = std::process::Command::new("/bin/ps")
            .args(["-A", "-o", "pid="])
            .env_clear()
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .env("LANG", "C")
            .env("LC_ALL", "C")
            .output()
            .map_err(|_| Exit::Io)?;
        if !output.status.success() {
            return Err(Exit::Io);
        }
        let text = String::from_utf8(output.stdout).map_err(|_| Exit::Io)?;
        let mut count = 0_usize;
        for line in text.lines() {
            count += 1;
            if count > 262_144 {
                return Err(Exit::Io);
            }
            let Some(pid) = parse_uint64(line.trim()).and_then(|pid| i32::try_from(pid).ok()) else {
                return Err(Exit::Io);
            };
            if observe(pid)? {
                return Ok(true);
            }
        }
        Ok(false)
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    {
        let mounts = mounts.unwrap_or_else(|| Path::new("/proc/self/mounts"));
        if !proc_mount_is_complete(mounts) {
            return Err(Exit::Io);
        }
        let mut found = false;
        let mut count = 0_usize;
        for entry in std::fs::read_dir("/proc").map_err(|_| Exit::Io)? {
            let entry = entry.map_err(|_| Exit::Io)?;
            count += 1;
            if count > 262_144 {
                return Err(Exit::Io);
            }
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(parse_uint64)
                .filter(|pid| *pid > 0)
                .and_then(|pid| i32::try_from(pid).ok())
            else {
                continue;
            };
            if observe(pid)? {
                found = true;
                break;
            }
        }
        if !proc_mount_is_complete(mounts) {
            return Err(Exit::Io);
        }
        Ok(found)
    }
}

/// A procfs that hides processes or belongs to another PID namespace cannot enumerate the session.
#[cfg(not(any(target_os = "macos", target_os = "ios")))]
fn proc_mount_is_complete(mounts: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(mounts) else {
        return false;
    };
    let mut found = false;
    for line in text.split_inclusive('\n') {
        if !line.ends_with('\n') {
            return false;
        }
        let fields: Vec<&str> = line.split([' ', '\t', '\n']).filter(|field| !field.is_empty()).collect();
        if fields.len() != 6 {
            return false;
        }
        if fields[1] != "/proc" {
            continue;
        }
        found = true;
        if fields[2] != "proc" {
            return false;
        }
        for option in fields[3].split(',').filter(|option| !option.is_empty()) {
            if let Some(value) = option.strip_prefix("hidepid=")
                && value != "0"
                && value != "off"
            {
                return false;
            }
            if option.starts_with("pidns=") {
                return false;
            }
        }
    }
    if !found {
        return false;
    }
    let Ok(target) = std::fs::read_link("/proc/self") else {
        return false;
    };
    target
        .to_str()
        .and_then(parse_uint64)
        .is_some_and(|visible| visible == u64::from(rustix::process::getpid().as_raw_nonzero().get().unsigned_abs()))
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::os::unix::fs::MetadataExt;

    use super::*;

    struct Fixture {
        dir: tempfile::TempDir,
    }

    impl Fixture {
        fn new() -> Self {
            Self { dir: tempfile::TempDir::new().expect("tempdir") }
        }

        fn tree(&self, token: &str) -> PathBuf {
            let path = self.dir.path().join(format!(".aiden-removing-{token}"));
            std::fs::create_dir_all(path.join("nested")).expect("tree");
            std::fs::write(path.join("file.txt"), "content").expect("file");
            std::fs::write(path.join("nested/other.txt"), "other").expect("other");
            path
        }
    }

    fn identity(path: &Path) -> ManagedWorktreeDirectoryIdentity {
        let metadata = std::fs::symlink_metadata(path).expect("identity");
        ManagedWorktreeDirectoryIdentity {
            path: path.to_path_buf(),
            device: i64::try_from(metadata.dev()).expect("dev"),
            inode: i64::try_from(metadata.ino()).expect("ino"),
            authorized_manifest_digest: None,
        }
    }

    #[test]
    fn a_removal_authorizes_the_manifest_then_removes_and_finalizes_it() {
        let f = Fixture::new();
        let tree = f.tree("token-1");
        let authorized = Cell::new(0);
        let authorize = |path: &Path, digest: &str| {
            assert_eq!(path, f.dir.path().join(".aiden-authorizing-token-1"));
            assert!(is_digest(digest));
            authorized.set(authorized.get() + 1);
            Ok(())
        };
        remove_managed_worktree_directory(&identity(&tree), Some(&authorize)).expect("removed");
        assert_eq!(authorized.get(), 1);
        assert!(std::fs::symlink_metadata(&tree).is_err());
        assert!(!managed_worktree_removal_manifest_present(&tree).expect("manifest"));
    }

    #[test]
    fn a_changed_identity_or_malformed_request_is_refused_before_any_unlink() {
        let f = Fixture::new();
        let tree = f.tree("token-2");
        let mut stale = identity(&tree);
        stale.device += 1;
        let error = remove_managed_worktree_directory(&stale, None).expect_err("identity");
        assert_eq!(error.failure, ManagedWorktreeRemovalFailure::IdentityChanged);
        assert!(tree.join("file.txt").is_file());

        let bare = f.dir.path().join("not-a-removal");
        std::fs::create_dir_all(&bare).expect("bare");
        let error = remove_managed_worktree_directory(&identity(&bare), None).expect_err("invalid");
        assert_eq!(error.failure, ManagedWorktreeRemovalFailure::InvalidInput);
        assert!(bare.is_dir());
    }

    #[test]
    fn a_mutation_during_authorization_preserves_the_checkout_for_review() {
        let f = Fixture::new();
        let tree = f.tree("token-3");
        let authorization = f.dir.path().join(".aiden-authorizing-token-3");
        let authorize = |_path: &Path, _digest: &str| {
            std::fs::write(authorization.join("late.txt"), "changed").expect("mutation");
            Ok(())
        };
        let error = remove_managed_worktree_directory(&identity(&tree), Some(&authorize)).expect_err("mutation");
        assert_eq!(error.failure, ManagedWorktreeRemovalFailure::MutationDetected);
        assert!(tree.join("late.txt").is_file());
        assert!(managed_worktree_removal_manifest_present(&tree).expect("manifest"));
    }

    #[test]
    fn a_resumed_removal_rejects_a_manifest_the_journal_did_not_authorize() {
        let f = Fixture::new();
        let tree = f.tree("token-4");
        let digest = std::cell::RefCell::new(String::new());
        let authorize = |_path: &Path, scanned: &str| {
            *digest.borrow_mut() = scanned.to_owned();
            Err("stop".to_owned())
        };
        assert!(remove_managed_worktree_directory(&identity(&tree), Some(&authorize)).is_err());
        let mut resume = identity(&tree);
        resume.authorized_manifest_digest = Some("1".repeat(64));
        let error = remove_managed_worktree_directory(&resume, None).expect_err("mismatch");
        assert_eq!(error.failure, ManagedWorktreeRemovalFailure::MutationDetected);
        assert!(tree.join("file.txt").is_file());
        resume.authorized_manifest_digest = Some(digest.borrow().clone());
        remove_managed_worktree_directory(&resume, None).expect("resumed");
        assert!(std::fs::symlink_metadata(&tree).is_err());
    }

    #[test]
    fn finalizing_a_manifest_requires_the_exact_digest() {
        let f = Fixture::new();
        let tree = f.tree("token-6");
        let manifest = f.dir.path().join(".aiden-removal-manifest-token-6");
        let contents = "manifest bytes\n";
        std::fs::write(&manifest, contents).expect("manifest");
        std::fs::set_permissions(&manifest, std::os::unix::fs::PermissionsExt::from_mode(0o600)).expect("mode");
        let digest = sha_hex(&Sha256::digest(contents.as_bytes()));
        let error = finalize_managed_worktree_removal_manifest(&tree, &"b".repeat(64)).expect_err("digest");
        assert_eq!(error.failure, ManagedWorktreeRemovalFailure::MutationDetected);
        assert!(manifest.exists());
        finalize_managed_worktree_removal_manifest(&tree, &digest).expect("finalized");
        assert!(!manifest.exists());
        assert!(!managed_worktree_removal_manifest_present(&tree).expect("manifest"));
    }

    #[test]
    fn session_audit_rejects_invalid_ids_and_sees_this_process() {
        assert_eq!(
            managed_worktree_session_has_members(0).expect_err("invalid").failure,
            ManagedWorktreeRemovalFailure::InvalidInput
        );
        let sid = rustix::process::getsid(None).expect("sid").as_raw_nonzero().get();
        assert!(managed_worktree_session_has_members(i64::from(sid)).expect("audit"));
    }
}
