//! Desktop Chromium `ProcessSingleton` interop (`docs/electron-cutover.md` §2 & §7 gate 3).
//!
//! Coordinates `aiden_profile::singleton::{probe, activate, claim}` with the Rust flock lease
//! (`ProfileLease`) so Electron and `aiden-desktop` never open the same profile concurrently, a
//! second launch of either brings the running window forward and exits cleanly, a running
//! `aiden-server` is never drained prematurely, stale/reused-PID/local-hostname-change locks do
//! not permanently lock out startup, and both locks release before post-exit update relaunches.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_core::{EnvSnapshot, IdSource, RandomIds};
use aiden_profile::ProfileLease;
use aiden_profile::lease::LeaseError;
use aiden_profile::singleton::{
    ClaimOptions, HostProbe, LockOwner, OnSecondInstance, RealHost, SecondInstance, SingletonClaim, SingletonError,
    activate, can_take_over_live_pid, claim, claim_replacing_stale, is_dead_socket_error, probe, read_lock_target,
};

use crate::app::AppPaths;

pub mod deep_link;

/// Timeout waiting for a running Electron or Rust instance to reply `ACK`.
pub const ACTIVATE_TIMEOUT: Duration = Duration::from_secs(5);
/// Bounded attempts to ride out a startup or shutdown race before classifying a socket as dead.
const STARTUP_RACE_ATTEMPTS: usize = 6;
/// Delay between startup/shutdown race probes.
const STARTUP_RACE_BACKOFF: Duration = Duration::from_millis(50);
/// Outer retry bound when `SingletonLock` changes owner mid-handshake.
const MAX_ACQUIRE_ROUNDS: usize = 3;
/// Safe upper bound for the Unix socket path (below macOS `SUN_LEN` 104 and Linux 108).
const MAX_SOCKET_PATH_BYTES: usize = 100;
/// Length of `/scoped_dirXXXXXX/SingletonSocket` appended under `temp_dir`.
const SCOPED_SOCKET_SUFFIX_BYTES: usize = "/scoped_dirXXXXXX/SingletonSocket".len();

/// Resolve a temp directory for the Chromium `scoped_dirXXXXXX/SingletonSocket` directory that
/// stays safely under `SUN_LEN`. Prefers `$TMPDIR` from `env` when it exists and fits; falls back
/// to `/tmp`.
pub fn resolve_socket_temp_dir(env: &EnvSnapshot) -> PathBuf {
    if let Some(raw) = env.non_empty("TMPDIR") {
        let candidate = PathBuf::from(raw.trim_end_matches('/'));
        let len = candidate.as_os_str().len().saturating_add(SCOPED_SOCKET_SUFFIX_BYTES);
        if len <= MAX_SOCKET_PATH_BYTES && candidate.is_dir() {
            return candidate;
        }
    }
    PathBuf::from("/tmp")
}

type ActivatorFn = Arc<dyn Fn(&SecondInstance) + Send + Sync>;

#[derive(Default)]
struct ActivationInner {
    activator: Option<ActivatorFn>,
    pending: Vec<SecondInstance>,
    received: Vec<SecondInstance>,
}

/// Thread-safe bridge from `aiden-profile`'s `aiden-process-singleton` listener thread to the
/// running Rune main window. Queues any second-instance activation that arrives between `claim`
/// and `attach_app_handle` so early second launches still bring the window forward.
#[derive(Clone, Default)]
pub struct ActivationBridge {
    inner: Arc<Mutex<ActivationInner>>,
}

impl ActivationBridge {
    /// Creates an unattached bridge.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ActivationInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Callback handed to [`aiden_profile::singleton::ClaimOptions::on_second_instance`].
    #[must_use]
    pub fn on_second_instance_callback(&self) -> OnSecondInstance {
        let bridge = self.clone();
        Arc::new(move |message| {
            let activator = {
                let mut guard = bridge.lock();
                guard.received.push(message.clone());
                match &guard.activator {
                    Some(cb) => Some(Arc::clone(cb)),
                    None => {
                        guard.pending.push(message.clone());
                        None
                    }
                }
            };
            if let Some(cb) = activator {
                cb(&message);
            }
        })
    }

    /// Attach a custom callback (used by tests to observe activations without a native window).
    pub fn attach_callback(&self, callback: ActivatorFn) {
        let pending = {
            let mut guard = self.lock();
            guard.activator = Some(Arc::clone(&callback));
            std::mem::take(&mut guard.pending)
        };
        for message in pending {
            callback(&message);
        }
    }

    /// Attach the running Rune main window handle. Any activation queued before attachment is
    /// applied immediately, unhiding, restoring/opening, forwarding any `aiden://` argument, and
    /// waking the main window.
    pub fn attach_app_handle(&self, handle: rune::AppHandle<crate::App>) {
        self.attach_callback(Arc::new(move |message| {
            handle.unhide_app();
            handle.open();
            if message.argv.len() > 1 {
                let argv = message.argv.clone();
                handle.update(move |app, tx| {
                    let _ = deep_link::handle_argv(app, &argv[1..], Some(tx));
                });
            }
            handle.wake();
        }));
    }

    /// Snapshot of every [`SecondInstance`] message delivered so far.
    #[must_use]
    pub fn received(&self) -> Vec<SecondInstance> {
        self.lock().received.clone()
    }
}

/// Combined profile ownership held for the lifetime of `aiden-desktop`: Chromium `ProcessSingleton`
/// (`SingletonLock`/`SingletonCookie`/`SingletonSocket`) plus the Rust flock lease (`aiden-rust.lock`).
pub struct DesktopProfileLock {
    claim: Option<SingletonClaim>,
    lease: Option<ProfileLease>,
    activation: ActivationBridge,
}

impl DesktopProfileLock {
    /// Attach the Rune main window handle so second launches bring it forward.
    pub fn attach_app_handle(&self, handle: rune::AppHandle<crate::App>) {
        self.activation.attach_app_handle(handle);
    }

    /// Inspect or attach to the second-instance activation bridge.
    #[must_use]
    pub fn activation(&self) -> &ActivationBridge {
        &self.activation
    }

    /// The `SingletonLock` symlink content written by this process.
    #[must_use]
    pub fn lock_content(&self) -> Option<&str> {
        self.claim.as_ref().map(SingletonClaim::lock_content)
    }

    /// The Unix socket path serving second-instance handoffs.
    #[must_use]
    pub fn socket_path(&self) -> Option<&Path> {
        self.claim.as_ref().map(SingletonClaim::socket_path)
    }

    /// Release `SingletonClaim` (stopping the listener thread and removing singleton links + temp
    /// socket dir) and then release `ProfileLease` (`aiden-rust.lock`). Call after `rune_app`
    /// exits and **before** `PostExitUpdateSlot::run_after_lease_release()`.
    pub fn release(mut self) {
        self.release_inner();
    }

    fn release_inner(&mut self) {
        if let Some(claim) = self.claim.take() {
            claim.release().ok();
        }
        if let Some(lease) = self.lease.take() {
            lease.release().ok();
        }
    }
}

impl Drop for DesktopProfileLock {
    fn drop(&mut self) {
        self.release_inner();
    }
}

/// Result of attempting to acquire profile ownership at `aiden-desktop` startup.
pub enum StartupOutcome {
    /// This process owns the profile and must hold the lock until orderly shutdown.
    Owned(DesktopProfileLock),
    /// An already-running Electron or Rust instance acknowledged activation; exit cleanly (0).
    Activated,
}

/// Injectable parameters for [`acquire_or_activate`].
pub struct AcquireOptions<'a> {
    /// Current working directory sent in the Chromium `START` frame.
    pub cwd: &'a str,
    /// Process `argv` sent in the Chromium `START` frame.
    pub argv: &'a [String],
    /// Temp directory for `scoped_dirXXXXXX/SingletonSocket`.
    pub temp_dir: &'a Path,
    /// Host probe (`RealHost` in production).
    pub host: &'a dyn HostProbe,
    /// ID generator (`RandomIds` in production).
    pub ids: &'a dyn IdSource,
    /// Timeout waiting for `ACK` on an existing owner's socket.
    pub activate_timeout: Duration,
    /// Maximum attempts to retry dead-socket activation during a startup/shutdown race.
    pub race_attempts: usize,
    /// Pause between startup/shutdown race probes.
    pub race_backoff: Duration,
    /// Sleep/wait hook (`std::thread::park_timeout` in production; no-op in fast unit tests).
    pub wait: &'a dyn Fn(Duration),
}

enum ActivateCheck {
    Activated,
    DeadSocket { lock_target: Option<String>, error: SingletonError },
    LockChanged,
    Unreachable(SingletonError),
}

fn try_activate_with_retries(
    user_data: &Path,
    expected_target: Option<&str>,
    options: &AcquireOptions<'_>,
) -> ActivateCheck {
    let attempts = options.race_attempts.max(1);
    let mut last_dead_error: Option<SingletonError> = None;
    for attempt in 0..attempts {
        match activate(user_data, options.cwd, options.argv, options.activate_timeout) {
            Ok(()) => return ActivateCheck::Activated,
            Err(err) if !is_dead_socket_error(&err) => return ActivateCheck::Unreachable(err),
            Err(err) => {
                last_dead_error = Some(err);
                let current_target = read_lock_target(user_data).ok().flatten();
                if current_target.as_deref() != expected_target {
                    return ActivateCheck::LockChanged;
                }
                if attempt + 1 < attempts {
                    (options.wait)(options.race_backoff);
                }
            }
        }
    }
    ActivateCheck::DeadSocket {
        lock_target: expected_target.map(str::to_owned),
        error: last_dead_error.unwrap_or(SingletonError::StaleSocket),
    }
}

/// Production desktop launch entry point: probes `SingletonLock`, activates a running Electron or
/// Rust owner if present, otherwise bootstraps the profile, acquires `ProfileLease` first (so a
/// running `aiden-server` is never drained prematurely), and claims `ProcessSingleton`.
pub fn acquire_for_launch(
    paths: &AppPaths,
    env: &EnvSnapshot,
    cwd: &str,
    argv: &[String],
) -> Result<StartupOutcome, String> {
    let temp_dir = resolve_socket_temp_dir(env);
    acquire_or_activate(
        paths,
        AcquireOptions {
            cwd,
            argv,
            temp_dir: &temp_dir,
            host: &RealHost,
            ids: &RandomIds,
            activate_timeout: ACTIVATE_TIMEOUT,
            race_attempts: STARTUP_RACE_ATTEMPTS,
            race_backoff: STARTUP_RACE_BACKOFF,
            wait: &std::thread::park_timeout,
        },
    )
}

/// Full ProcessSingleton + ProfileLease acquisition state machine with injectable dependencies.
pub fn acquire_or_activate(paths: &AppPaths, options: AcquireOptions<'_>) -> Result<StartupOutcome, String> {
    for _round in 0..MAX_ACQUIRE_ROUNDS {
        let initial_owner = probe(&paths.user_data, options.host).map_err(|e| e.to_string())?;
        let stale_target = match initial_owner {
            LockOwner::Live { pid } => {
                let expected = read_lock_target(&paths.user_data).map_err(|e| e.to_string())?;
                match try_activate_with_retries(&paths.user_data, expected.as_deref(), &options) {
                    ActivateCheck::Activated => return Ok(StartupOutcome::Activated),
                    ActivateCheck::LockChanged => continue,
                    ActivateCheck::Unreachable(err) => {
                        return Err(format!("the profile is in use by process {pid}: {err}"));
                    }
                    ActivateCheck::DeadSocket { lock_target, error } => {
                        // Never steal a profile from a live Aiden/Electron process (or an
                        // uninspectable process) just because its socket folder was cleaned or its
                        // accept backlog refused connections. Only recover when the PID is dead or
                        // positively identified as an unrelated reused-PID executable.
                        if !can_take_over_live_pid(options.host, pid) {
                            return Err(format!("the profile is in use by process {pid}: {error}"));
                        }
                        lock_target
                    }
                }
            }
            LockOwner::OtherHost { host: other_host, pid } => {
                let expected = read_lock_target(&paths.user_data).map_err(|e| e.to_string())?;
                match try_activate_with_retries(&paths.user_data, expected.as_deref(), &options) {
                    ActivateCheck::Activated => return Ok(StartupOutcome::Activated),
                    ActivateCheck::LockChanged => continue,
                    ActivateCheck::Unreachable(err) => {
                        return Err(format!(
                            "the profile is in use on another computer ({other_host}, pid {pid}): {err}"
                        ));
                    }
                    ActivateCheck::DeadSocket { lock_target, error } => {
                        if !options.host.is_local_filesystem(&paths.user_data) {
                            return Err(SingletonError::OtherHost { host: other_host }.to_string());
                        }
                        if !can_take_over_live_pid(options.host, pid) {
                            return Err(format!("the profile is in use by process {pid} ({other_host}): {error}"));
                        }
                        lock_target
                    }
                }
            }
            LockOwner::Free | LockOwner::Stale { .. } | LockOwner::Unreadable => None,
        };

        // Only create profile directories once we know we are not handing off to a live owner.
        crate::launch::bootstrap(paths)?;

        // Acquire the Rust flock lease BEFORE claiming Chromium's SingletonLock so that if
        // `aiden-server` holds the profile, we fail cleanly without ever writing SingletonLock
        // (which would otherwise cause `aiden-server`'s SingletonLockWatch to drain and exit).
        let lease = match ProfileLease::acquire(&paths.user_data) {
            Ok(lease) => lease,
            Err(LeaseError::Held) => {
                // Another Rust desktop instance may be mid-startup between ProfileLease::acquire
                // and singleton::claim; check briefly whether SingletonLock becomes active.
                if try_activate_racing_desktop(&paths.user_data, &options) {
                    return Ok(StartupOutcome::Activated);
                }
                return Err(LeaseError::Held.to_string());
            }
            Err(LeaseError::Io(err)) => return Err(err.to_string()),
        };

        let activation = ActivationBridge::new();
        let claim_opts = ClaimOptions {
            temp_dir: options.temp_dir,
            host: options.host,
            ids: options.ids,
            on_second_instance: activation.on_second_instance_callback(),
        };
        let claimed = match stale_target {
            Some(expected_stale) => {
                // Final safety check after acquiring ProfileLease: if a live holder just finished
                // binding the socket, hand off to it instead of replacing its links.
                if activate(&paths.user_data, options.cwd, options.argv, options.activate_timeout).is_ok() {
                    drop(lease);
                    return Ok(StartupOutcome::Activated);
                }
                claim_replacing_stale(&paths.user_data, &expected_stale, claim_opts)
            }
            None => claim(&paths.user_data, claim_opts),
        };

        match claimed {
            Ok(claim) => {
                return Ok(StartupOutcome::Owned(DesktopProfileLock {
                    claim: Some(claim),
                    lease: Some(lease),
                    activation,
                }));
            }
            Err(SingletonError::Held { pid }) => {
                // Electron (or another desktop) claimed SingletonLock between probe and claim.
                // Release our flock immediately, then try to activate the winner.
                drop(lease);
                let expected = read_lock_target(&paths.user_data).ok().flatten();
                match try_activate_with_retries(&paths.user_data, expected.as_deref(), &options) {
                    ActivateCheck::Activated => return Ok(StartupOutcome::Activated),
                    ActivateCheck::LockChanged => continue,
                    ActivateCheck::DeadSocket { error, .. } => {
                        if !can_take_over_live_pid(options.host, pid) {
                            return Err(format!("the profile is in use by process {pid}: {error}"));
                        }
                        continue;
                    }
                    ActivateCheck::Unreachable(err) => {
                        return Err(format!("the profile is in use by process {pid}: {err}"));
                    }
                }
            }
            Err(err) => {
                drop(lease);
                return Err(err.to_string());
            }
        }
    }

    Err("could not acquire profile singleton after concurrent ownership changes".to_owned())
}

fn try_activate_racing_desktop(user_data: &Path, options: &AcquireOptions<'_>) -> bool {
    let attempts = options.race_attempts.max(1);
    for attempt in 0..attempts {
        if matches!(probe(user_data, options.host), Ok(LockOwner::Live { .. } | LockOwner::OtherHost { .. }))
            && activate(user_data, options.cwd, options.argv, options.activate_timeout).is_ok()
        {
            return true;
        }
        if attempt + 1 < attempts {
            (options.wait)(options.race_backoff);
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_socket_temp_dir_prefers_short_tmpdir_and_falls_back_when_too_long() {
        let short = tempfile::tempdir_in("/tmp").unwrap();
        let short_str = short.path().to_string_lossy().into_owned();
        let env = EnvSnapshot::from_pairs([("TMPDIR", short_str.as_str())]);
        assert_eq!(resolve_socket_temp_dir(&env), short.path());

        let long_path = format!("/tmp/{}", "a".repeat(90));
        let env_long = EnvSnapshot::from_pairs([("TMPDIR", long_path.as_str())]);
        assert_eq!(resolve_socket_temp_dir(&env_long), PathBuf::from("/tmp"));

        let env_missing = EnvSnapshot::from_pairs(std::iter::empty::<(&str, &str)>());
        assert_eq!(resolve_socket_temp_dir(&env_missing), PathBuf::from("/tmp"));
    }

    #[test]
    fn activation_bridge_queues_early_second_instance_until_attached() {
        let bridge = ActivationBridge::new();
        let cb = bridge.on_second_instance_callback();
        cb(SecondInstance { cwd: "/work".into(), argv: vec!["aiden-desktop".into()], additional_data: None });

        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_clone = Arc::clone(&seen);
        bridge.attach_callback(Arc::new(move |msg| {
            seen_clone.lock().unwrap().push(msg.clone());
        }));
        assert_eq!(seen.lock().unwrap().len(), 1);
        assert_eq!(seen.lock().unwrap()[0].cwd, "/work");

        cb(SecondInstance { cwd: "/next".into(), argv: vec!["aiden-desktop".into()], additional_data: None });
        assert_eq!(seen.lock().unwrap().len(), 2);
        assert_eq!(bridge.received().len(), 2);
    }
}
