//! Git binary resolution (`git-executable.ts`): absolute `PATH` entries only, never Apple's
//! install-on-demand shim, memoized per binary/`PATH`/`DEVELOPER_DIR` with a one-probe
//! revalidation, and the Apple code-signature check for `/usr/bin/git`.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

use aiden_core::{Clock, EnvSnapshot};

use crate::cancel::{CancelToken, cancelled};
use crate::env::Environment;
use crate::runner::{ProcessEnd, ProcessLimits, run_process};

/// The host family resolution follows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecPlatform {
    /// macOS: `/usr/bin/git` may be Apple's installer shim.
    Darwin,
    /// Linux and other POSIX hosts.
    Linux,
    /// Windows: lookup is left to the OS.
    Windows,
}

impl ExecPlatform {
    /// The platform this build runs on.
    pub const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::Darwin
        } else if cfg!(windows) {
            Self::Windows
        } else {
            Self::Linux
        }
    }
}

/// Apple's install-on-demand shim.
pub const APPLE_SHIM: &str = "/usr/bin/git";
/// The Command Line Tools Git.
pub const COMMAND_LINE_TOOLS_GIT: &str = "/Library/Developer/CommandLineTools/usr/bin/git";
/// The message when no usable Git exists.
pub const GIT_UNAVAILABLE: &str =
    "Git is not installed or unavailable. Install Git to use repository features; ordinary chat does not require it.";
/// How long a resolution is trusted before the full search reruns.
pub const DEFAULT_RESOLUTION_TTL_MS: i64 = 5 * 60_000;

/// Why no executable was returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolveError {
    /// The caller cancelled.
    Aborted,
    /// No usable Git ([`GIT_UNAVAILABLE`]).
    Unavailable,
}

/// The filesystem and `xcode-select` seams (`GitExecutableDependencies`).
pub trait GitExecutableDeps: Send + Sync {
    /// The host family.
    fn platform(&self) -> ExecPlatform;
    /// The real path of `candidate` when it is an executable regular file.
    fn executable_path(&self, candidate: &str) -> Option<String>;
    /// `xcode-select --print-path`, which never requests an installation.
    fn developer_directory(&self, env: &EnvSnapshot, cancel: Option<&CancelToken>) -> Result<String, String>;
}

/// The real filesystem and `/usr/bin/xcode-select`.
#[derive(Clone)]
pub struct SystemDeps {
    clock: Arc<dyn Clock>,
}

impl std::fmt::Debug for SystemDeps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SystemDeps").finish_non_exhaustive()
    }
}

impl SystemDeps {
    /// System dependencies timing their probes on `clock`.
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self { clock }
    }
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else { return false };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

impl GitExecutableDeps for SystemDeps {
    fn platform(&self) -> ExecPlatform {
        ExecPlatform::current()
    }

    fn executable_path(&self, candidate: &str) -> Option<String> {
        let path = Path::new(candidate);
        if !is_executable_file(path) {
            return None;
        }
        std::fs::canonicalize(path).ok().and_then(|p| p.to_str().map(str::to_owned))
    }

    fn developer_directory(&self, env: &EnvSnapshot, cancel: Option<&CancelToken>) -> Result<String, String> {
        let env: Environment = env.iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
        let limits = ProcessLimits { timeout_ms: 2_000, max_buffer_bytes: 16_384 };
        match run_process(
            "/usr/bin/xcode-select",
            &["--print-path"],
            Path::new("/"),
            &env,
            limits,
            cancel,
            &*self.clock,
        ) {
            ProcessEnd::Exited { code: Some(0), stdout, .. } => Ok(String::from_utf8_lossy(&stdout).trim().to_owned()),
            _ => Err("No active developer directory".to_owned()),
        }
    }
}

/// `path.resolve` / `path.join` for POSIX paths: lexical, `..` stops at the root.
pub fn normalize_posix(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    format!("/{}", parts.join("/"))
}

fn resolve_against(cwd: &str, binary: &str) -> String {
    if binary.starts_with('/') { normalize_posix(binary) } else { normalize_posix(&format!("{cwd}/{binary}")) }
}

fn check(cancel: Option<&CancelToken>) -> Result<(), ResolveError> {
    if cancelled(cancel) { Err(ResolveError::Aborted) } else { Ok(()) }
}

/// `resolveGitExecutable`.
pub fn resolve_git_executable(
    binary: &str,
    cwd: &str,
    env: &EnvSnapshot,
    cancel: Option<&CancelToken>,
    deps: &dyn GitExecutableDeps,
) -> Result<String, ResolveError> {
    check(cancel)?;
    let platform = deps.platform();
    if platform == ExecPlatform::Windows {
        return Ok(binary.to_owned());
    }
    let candidates: Vec<String> = if binary.contains('/') {
        vec![resolve_against(cwd, binary)]
    } else {
        env.get("PATH")
            .unwrap_or("/usr/bin:/bin")
            .split(':')
            // Automatic metadata reads must never discover executables in the workspace.
            .filter(|dir| dir.starts_with('/'))
            .map(|dir| normalize_posix(&format!("{dir}/{binary}")))
            .collect()
    };
    for candidate in candidates {
        let executable = deps.executable_path(&candidate);
        check(cancel)?;
        let Some(executable) = executable else { continue };
        if platform != ExecPlatform::Darwin || executable != APPLE_SHIM {
            return Ok(executable);
        }
        match deps.developer_directory(env, cancel) {
            Ok(developer_dir) if developer_dir.starts_with('/') => {
                let installed = deps.executable_path(&normalize_posix(&format!("{developer_dir}/usr/bin/git")));
                check(cancel)?;
                if let Some(installed) = installed.filter(|p| p != APPLE_SHIM) {
                    return Ok(installed);
                }
            }
            _ => check(cancel)?,
        }
        // CLT may be installed even when the selected developer directory is absent or stale.
        let command_line_git = deps.executable_path(COMMAND_LINE_TOOLS_GIT);
        check(cancel)?;
        if let Some(found) = command_line_git.filter(|p| p != APPLE_SHIM) {
            return Ok(found);
        }
        // A GUI PATH may put Apple's shim before Homebrew. Keep looking for a real Git.
    }
    Err(ResolveError::Unavailable)
}

type Key = (String, Option<String>, Option<String>);

#[derive(Default)]
struct Flight {
    result: Mutex<Option<Result<String, ResolveError>>>,
    done: Condvar,
}

#[derive(Default)]
struct Memo {
    resolved: Mutex<HashMap<Key, (String, i64)>>,
    pending: Mutex<HashMap<Key, Arc<Flight>>>,
}

/// `createGitExecutableResolver`: memoized resolution. A hit is revalidated with one probe of the
/// resolved file, failures are never cached, and concurrent callers share one resolution that no
/// single caller's cancellation can fail.
pub struct GitExecutableResolver {
    deps: Arc<dyn GitExecutableDeps>,
    ttl_ms: i64,
    clock: Arc<dyn Clock>,
    memo: Arc<Memo>,
}

impl std::fmt::Debug for GitExecutableResolver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GitExecutableResolver").field("ttl_ms", &self.ttl_ms).finish_non_exhaustive()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn settle(flight: &Flight, result: Result<String, ResolveError>) {
    *lock(&flight.result) = Some(result);
    flight.done.notify_all();
}

impl GitExecutableResolver {
    /// A resolver over `deps`, trusting a result for `ttl_ms` (default five minutes) on `clock`.
    pub fn new(deps: Arc<dyn GitExecutableDeps>, ttl_ms: Option<i64>, clock: Arc<dyn Clock>) -> Self {
        Self { deps, ttl_ms: ttl_ms.unwrap_or(DEFAULT_RESOLUTION_TTL_MS), clock, memo: Arc::default() }
    }

    /// The system resolver.
    pub fn system(clock: Arc<dyn Clock>) -> Self {
        Self::new(Arc::new(SystemDeps::new(Arc::clone(&clock))), None, clock)
    }

    fn cached_hit(
        &self,
        key: &Key,
        direct: Option<&str>,
        cancel: Option<&CancelToken>,
    ) -> Result<Option<String>, ResolveError> {
        let cached = lock(&self.memo.resolved).get(key).cloned();
        let Some((executable, at)) = cached else { return Ok(None) };
        if self.clock.now_ms() - at < self.ttl_ms {
            let current = match direct {
                Some(direct) => {
                    let direct_current = self.deps.executable_path(direct);
                    check(cancel)?;
                    if direct_current.as_deref() == Some(executable.as_str()) {
                        return Ok(Some(executable));
                    }
                    if self.deps.platform() == ExecPlatform::Darwin && direct_current.as_deref() == Some(APPLE_SHIM) {
                        self.deps.executable_path(&executable)
                    } else {
                        None
                    }
                }
                None => self.deps.executable_path(&executable),
            };
            check(cancel)?;
            if current.as_deref() == Some(executable.as_str()) {
                return Ok(Some(executable));
            }
        }
        let mut resolved = lock(&self.memo.resolved);
        if resolved.get(key).is_some_and(|(e, a)| *e == executable && *a == at) {
            resolved.remove(key);
        }
        Ok(None)
    }

    /// Resolve `binary` for a command in `cwd` with `env`.
    pub fn resolve(
        &self,
        binary: &str,
        cwd: &str,
        env: &EnvSnapshot,
        cancel: Option<&CancelToken>,
    ) -> Result<String, ResolveError> {
        check(cancel)?;
        if self.deps.platform() == ExecPlatform::Windows {
            return Ok(binary.to_owned());
        }
        let direct = binary.contains('/').then(|| resolve_against(cwd, binary));
        let key: Key = (
            direct.clone().unwrap_or_else(|| binary.to_owned()),
            env.get("PATH").map(str::to_owned),
            env.get("DEVELOPER_DIR").map(str::to_owned),
        );
        if let Some(hit) = self.cached_hit(&key, direct.as_deref(), cancel)? {
            return Ok(hit);
        }
        let flight = {
            let mut pending = lock(&self.memo.pending);
            if let Some(flight) = pending.get(&key) {
                Arc::clone(flight)
            } else {
                let flight = Arc::new(Flight::default());
                pending.insert(key.clone(), Arc::clone(&flight));
                drop(pending);
                self.launch(Arc::clone(&flight), key, binary.to_owned(), cwd.to_owned(), env.clone());
                flight
            }
        };
        let mut result = lock(&flight.result);
        loop {
            if let Some(done) = result.as_ref() {
                return done.clone();
            }
            check(cancel)?;
            result = match flight.done.wait_timeout(result, Duration::from_millis(10)) {
                Ok((guard, _)) => guard,
                Err(poisoned) => poisoned.into_inner().0,
            };
        }
    }

    /// The shared resolution runs on its own thread, so it never inherits one caller's token.
    fn launch(&self, flight: Arc<Flight>, key: Key, binary: String, cwd: String, env: EnvSnapshot) {
        let deps = Arc::clone(&self.deps);
        let clock = Arc::clone(&self.clock);
        let memo = Arc::clone(&self.memo);
        let shared = Arc::clone(&flight);
        let spawned = std::thread::Builder::new().name("aiden-git-resolve".to_owned()).spawn(move || {
            let result = resolve_git_executable(&binary, &cwd, &env, None, &*deps);
            if let Ok(executable) = &result {
                lock(&memo.resolved).insert(key.clone(), (executable.clone(), clock.now_ms()));
            }
            lock(&memo.pending).remove(&key);
            settle(&shared, result);
        });
        if spawned.is_err() {
            settle(&flight, Err(ResolveError::Unavailable));
        }
    }
}

/// `verifyAppleSignedGitBinary`: whether `path` carries Apple's `com.apple.git` signature
/// (`codesign --verify --strict`, a 2-second limit, a fixed minimal environment).
pub fn verify_apple_signed_git_binary(path: &str, clock: &dyn Clock) -> bool {
    let env: Environment = [("PATH", "/usr/bin:/bin"), ("LANG", "C"), ("LC_ALL", "C")]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
    let args = ["--verify", "--strict", "-R", "=anchor apple and identifier \"com.apple.git\"", "--", path];
    let limits = ProcessLimits { timeout_ms: 2_000, max_buffer_bytes: 64 * 1024 };
    matches!(
        run_process("/usr/bin/codesign", &args, Path::new("/"), &env, limits, None, clock),
        ProcessEnd::Exited { code: Some(0), .. }
    )
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn only_apples_git_passes_the_signature_check() {
        let clock = aiden_core::SystemClock::new();
        // Apple's Git (Command Line Tools or Xcode) carries com.apple.git; the shim does not.
        let env = EnvSnapshot::from_pairs([("PATH", "/usr/bin:/bin")]);
        let deps = SystemDeps::new(Arc::new(aiden_core::SystemClock::new()));
        if let Ok(git) = resolve_git_executable("git", "/", &env, None, &deps)
            && (git.starts_with("/Library/Developer/") || git.starts_with("/Applications/Xcode"))
        {
            assert!(verify_apple_signed_git_binary(&git, &clock), "{git}");
        }
        assert!(!verify_apple_signed_git_binary(APPLE_SHIM, &clock));
        assert!(!verify_apple_signed_git_binary("/bin/ls", &clock));
        assert!(!verify_apple_signed_git_binary("/nonexistent/git", &clock));
    }
}
