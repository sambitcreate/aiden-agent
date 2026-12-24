//! Live wiring for Linux dictation paste (`main/services/dictation-paste-linux.ts`): a PATH probe
//! on the real filesystem, keystroke tools (xdotool, wtype, dotool, ydotool) started without a
//! shell, and the clipboard. The decisions (tool order, chords, typing, the delayed clipboard
//! restore) are `aiden_voice::paste_linux::LinuxPaster`'s; this file is only the OS boundary.
//!
//! Electron's `clipboard` reads and writes synchronously; Rune's clipboard is an async worker
//! the paste sequence can't wait on, so the clipboard goes through the session's own tools:
//! `wl-copy`/`wl-paste` on Wayland, `xclip` (else `xsel`) on X11.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_core::Clock;
use aiden_voice::paste::PasteDeliveryResult;
use aiden_voice::paste_linux::{
    ClipboardKind, KEY_TOOL_TIMEOUT_MS, LinuxPasteDeps, LinuxPaster, LinuxRunOptions, LinuxRunResult, LinuxSessionType,
    detect_linux_session, wl_copy_command,
};
use aiden_voice::preferences::DictationLinuxPasteMethod;

/// `OUTPUT_LIMIT`: at most 16 KiB of a tool's stdout/stderr is kept.
pub const OUTPUT_LIMIT: usize = 16 * 1024;
const CLIPBOARD_TIMEOUT_MS: u64 = 2_000;
const POLL: Duration = Duration::from_millis(10);

/// `runLinuxTool`: starts `file` with `args` directly (no shell), feeds `stdin`, keeps at most
/// [`OUTPUT_LIMIT`] of each stream and kills the child (SIGKILL) when `timeout_ms` passes.
pub fn run_linux_tool(file: &str, args: &[String], options: &LinuxRunOptions) -> LinuxRunResult {
    let mut command = Command::new(file);
    command.args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    if let Some(env) = &options.env {
        command.envs(env);
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => return LinuxRunResult::SpawnError(error.to_string()),
    };
    let reader = |stream: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut out = Vec::new();
            if let Some(stream) = stream {
                // Keep reading past the limit so the child never blocks on a full pipe.
                let mut limited = stream;
                let mut buf = [0u8; 4096];
                while let Ok(n) = limited.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    let room = OUTPUT_LIMIT.saturating_sub(out.len());
                    out.extend_from_slice(&buf[..n.min(room)]);
                }
            }
            String::from_utf8_lossy(&out).into_owned()
        })
    };
    let stdout = reader(child.stdout.take().map(|s| Box::new(s) as Box<dyn Read + Send>));
    let stderr = reader(child.stderr.take().map(|s| Box::new(s) as Box<dyn Read + Send>));
    if let Some(mut stdin) = child.stdin.take() {
        // A tool that exits early closes the pipe; that shows in its exit status.
        drop(stdin.write_all(options.stdin.as_deref().unwrap_or_default().as_bytes()));
    }
    // Waits in POLL steps without a sleep call: a channel nobody sends on times out each step.
    let (_keep, tick) = channel::<()>();
    let steps = options.timeout_ms.div_ceil(10).max(1);
    let mut status = None;
    for _ in 0..steps {
        match child.try_wait() {
            Ok(Some(done)) => {
                status = Some(done);
                break;
            }
            Ok(None) => {
                let _timed_out = tick.recv_timeout(POLL).is_err();
            }
            Err(error) => return LinuxRunResult::SpawnError(error.to_string()),
        }
    }
    let Some(status) = status.or_else(|| child.try_wait().ok().flatten()) else {
        drop(child.kill());
        drop(child.wait());
        return LinuxRunResult::Timeout;
    };
    LinuxRunResult::Exit {
        code: status.code(),
        stdout: stdout.join().unwrap_or_default(),
        stderr: stderr.join().unwrap_or_default(),
    }
}

/// A tool to run: `(program, args)`.
pub type ToolCommand = (String, Vec<String>);

/// The clipboard tool for this session and buffer, as `(program, args)` to read and to write.
#[must_use]
pub fn clipboard_commands(
    env: &BTreeMap<String, String>,
    kind: ClipboardKind,
    has: impl Fn(&str) -> bool,
) -> Option<(ToolCommand, ToolCommand)> {
    let primary = kind == ClipboardKind::Selection;
    let wayland = env.get("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
        || env.get("XDG_SESSION_TYPE").is_some_and(|v| v.eq_ignore_ascii_case("wayland"));
    let owned = |items: &[&str]| items.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    if wayland && has("wl-paste") && has("wl-copy") {
        let mut read = owned(&["--no-newline"]);
        let mut write = Vec::new();
        if primary {
            read.push("--primary".to_owned());
            write.push("--primary".to_owned());
        }
        return Some((("wl-paste".to_owned(), read), ("wl-copy".to_owned(), write)));
    }
    let selection = if primary { "primary" } else { "clipboard" };
    if has("xclip") {
        return Some((
            ("xclip".to_owned(), owned(&["-selection", selection, "-o"])),
            ("xclip".to_owned(), owned(&["-selection", selection, "-i"])),
        ));
    }
    if has("xsel") {
        let flag = if primary { "--primary" } else { "--clipboard" };
        return Some((("xsel".to_owned(), owned(&[flag, "--output"])), ("xsel".to_owned(), owned(&[flag, "--input"]))));
    }
    None
}

/// `createLinuxPaster`'s live deps.
pub struct LiveLinuxPasteDeps {
    clock: Arc<dyn Clock>,
    env_override: Option<BTreeMap<String, String>>,
}

impl LiveLinuxPasteDeps {
    #[must_use]
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self { clock, env_override: None }
    }

    /// Creates live deps with an injected environment snapshot (for deterministic tests on any OS).
    #[must_use]
    pub fn with_env(clock: Arc<dyn Clock>, env: BTreeMap<String, String>) -> Self {
        Self { clock, env_override: Some(env) }
    }

    fn which(&self, name: &str) -> Option<String> {
        let env = self.env();
        aiden_voice::paste_linux::find_executables(env.get("PATH").map(String::as_str), &[name], is_executable_file)
            .remove(name)
    }
}

/// `runWlCopy`: whether `wl-copy` took `text`. It forks the child that serves the clipboard, so
/// only the parent's exit is waited for, and nothing is captured.
fn run_wl_copy(path: &str, text: &str, kind: ClipboardKind) -> bool {
    let (args, stdin) = wl_copy_command(text, kind == ClipboardKind::Selection);
    let Ok(mut child) =
        Command::new(path).args(args).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()
    else {
        return false;
    };
    if let Some(mut pipe) = child.stdin.take() {
        pipe.write_all(stdin.unwrap_or_default().as_bytes()).ok();
    }
    // Nothing is ever sent: the timeout is the poll interval.
    let (_keep, tick) = channel::<()>();
    for _ in 0..KEY_TOOL_TIMEOUT_MS / u64::try_from(POLL.as_millis()).unwrap_or(1) {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) => {
                tick.recv_timeout(POLL).ok();
            }
            Err(_) => return false,
        }
    }
    child.kill().ok();
    child.wait().ok();
    false
}

/// `isExecutableFile`: a regular file with an execute bit.
fn is_executable_file(path: &str) -> bool {
    let Ok(meta) = std::fs::metadata(path) else { return false };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

impl LinuxPasteDeps for LiveLinuxPasteDeps {
    #[allow(clippy::disallowed_methods, reason = "process.env: the keystroke tools need the session's environment")]
    fn env(&self) -> BTreeMap<String, String> {
        if let Some(env) = &self.env_override {
            return env.clone();
        }
        std::env::vars().collect()
    }

    fn is_executable_file(&mut self, file_path: &str) -> bool {
        is_executable_file(file_path)
    }

    fn run(&mut self, file: &str, args: &[String], options: LinuxRunOptions) -> LinuxRunResult {
        run_linux_tool(file, args, &options)
    }

    fn read_clipboard(&self, kind: ClipboardKind) -> String {
        let env = self.env();
        let Some(((program, args), _)) = clipboard_commands(&env, kind, |n| self.which(n).is_some()) else {
            return String::new();
        };
        let path = self.which(&program).unwrap_or(program);
        match run_linux_tool(
            &path,
            &args,
            &LinuxRunOptions { stdin: None, env: None, timeout_ms: CLIPBOARD_TIMEOUT_MS },
        ) {
            LinuxRunResult::Exit { code: Some(0), stdout, .. } => stdout,
            _ => String::new(),
        }
    }

    /// `createWaylandClipboardWriter`: on Wayland `wl-copy` first, which works while Aiden is not
    /// focused, then whatever clipboard tool the session has.
    fn write_clipboard(&mut self, text: &str, kind: ClipboardKind) {
        let env = self.env();
        if detect_linux_session(&env).session_type == LinuxSessionType::Wayland
            && let Some(path) = self.which("wl-copy")
            && run_wl_copy(&path, text, kind)
        {
            return;
        }
        let Some((_, (program, args))) = clipboard_commands(&env, kind, |n| self.which(n).is_some()) else {
            return;
        };
        let path = self.which(&program).unwrap_or(program);
        // `wl-copy` and `xclip -i` keep serving the selection after reading stdin, so their
        // output is not waited on.
        let Ok(mut child) =
            Command::new(path).args(&args).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()
        else {
            return;
        };
        if let Some(mut stdin) = child.stdin.take() {
            drop(stdin.write_all(text.as_bytes()));
        }
        // Reaps the server once it exits (when another app takes the selection).
        std::thread::spawn(move || drop(child.wait()));
    }

    fn socket_owner(&self, socket_path: &str) -> Option<u32> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::{FileTypeExt, MetadataExt};
            let meta = std::fs::metadata(socket_path).ok()?;
            meta.file_type().is_socket().then(|| meta.uid())
        }
        #[cfg(not(unix))]
        {
            let _ = socket_path;
            None
        }
    }

    fn uid(&self) -> u32 {
        #[cfg(unix)]
        {
            rustix::process::getuid().as_raw()
        }
        #[cfg(not(unix))]
        {
            u32::MAX
        }
    }

    fn now(&self) -> u64 {
        u64::try_from(self.clock.now_ms()).unwrap_or_default()
    }
}

/// `linuxPaster()`: one paster per app (its PATH and ydotool caches live across dictations).
#[derive(Clone)]
pub struct SharedLinuxPaster(Arc<Mutex<LinuxPaster<LiveLinuxPasteDeps>>>);

impl SharedLinuxPaster {
    #[must_use]
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self::with_deps(LiveLinuxPasteDeps::new(clock))
    }

    /// Creates a shared paster backed by explicit [`LiveLinuxPasteDeps`].
    #[must_use]
    pub fn with_deps(deps: LiveLinuxPasteDeps) -> Self {
        Self(Arc::new(Mutex::new(LinuxPaster::new(deps))))
    }

    /// `linuxPaster().status()`: probe the Linux session and available keystroke tools.
    #[must_use]
    pub fn status(&self) -> aiden_voice::paste_linux::LinuxPasteStatus {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).status()
    }

    /// `linuxPaster().deliver(text, method)`. A paste that replaced the clipboard restores the
    /// previous contents after the paster's delay (`setTimer`), on a background thread.
    pub fn deliver(&self, text: &str, method: DictationLinuxPasteMethod) -> PasteDeliveryResult {
        let mut paster = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let result = paster.deliver(text, method);
        if let Some(delay) = paster.pending_restore_delay_ms() {
            let shared = Arc::clone(&self.0);
            std::thread::spawn(move || {
                let (_keep, wait) = channel::<()>();
                let _timed_out = wait.recv_timeout(Duration::from_millis(delay)).is_err();
                shared.lock().unwrap_or_else(PoisonError::into_inner).flush_pending_restore();
            });
        }
        result
    }
}

/// How long a closed helper gets to end its desktop session before it is killed.
const PORTAL_STOP_GRACE: Duration = Duration::from_secs(1);
/// TS `BIND_TIMEOUT_MS` (`linux-dictation-portal.ts`): 120 s for the user to approve the portal dialog.
pub const PORTAL_BIND_TIMEOUT_MS: u64 = 120_000;
/// TS `MAX_LINE_BUFFER_BYTES` (`linux-dictation-portal.ts:74`): bounded stdout chunk/line cap.
pub const MAX_PORTAL_LINE_BYTES: usize = 4_096;

/// `spawnHelper(preferredTrigger)`: the explicit `bind` verb with the shortcut Aiden suggests to
/// the desktop, and only the local desktop bus out of `environment`.
fn portal_helper_command(
    helper: &std::path::Path,
    preferred_trigger: Option<&str>,
    environment: &BTreeMap<String, String>,
) -> Command {
    let mut command = Command::new(helper);
    command
        .arg("bind")
        .args(preferred_trigger)
        .env_clear()
        .envs(aiden_bots::capability::linux_desktop_bus_environment::linux_desktop_bus_environment(environment))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    command
}

/// Reap a closed helper: it has [`PORTAL_STOP_GRACE`] to leave by itself, then it is killed.
fn reap_portal_helper(mut child: std::process::Child) {
    std::thread::spawn(move || {
        // Nothing is ever sent: the timeout is the poll interval.
        let (_keep, tick) = channel::<()>();
        for _ in 0..PORTAL_STOP_GRACE.as_millis() / POLL.as_millis() {
            if !matches!(child.try_wait(), Ok(None)) {
                return;
            }
            tick.recv_timeout(POLL).ok();
        }
        child.kill().ok();
        child.wait().ok();
    });
}

/// Helper process handle for [`aiden_voice::portal::LinuxDictationPortal`]. The first kill ends
/// its stdin, asks it to stop (SIGTERM, so it closes its desktop session) and hands it to a reaper
/// that escalates to SIGKILL.
pub struct SystemPortalChild {
    child: Option<std::process::Child>,
}

impl aiden_voice::portal::PortalChild for SystemPortalChild {
    fn kill(&mut self, signal: aiden_voice::portal::PortalKillSignal) {
        let Some(mut child) = self.child.take() else { return };
        drop(child.stdin.take());
        match signal {
            aiden_voice::portal::PortalKillSignal::Default => {
                #[cfg(unix)]
                rustix::process::kill_process(rustix::process::Pid::from_child(&child), rustix::process::Signal::TERM)
                    .ok();
            }
            aiden_voice::portal::PortalKillSignal::SigKill => {
                child.kill().ok();
            }
        }
        reap_portal_helper(child);
    }

    fn has_exited(&self) -> bool {
        self.child.is_none()
    }
}

/// Live Linux XDG GlobalShortcuts portal supervisor backed by
/// [`aiden_voice::portal::LinuxDictationPortal`].
pub struct LinuxPortalHost {
    portal: Arc<Mutex<aiden_voice::portal::LinuxDictationPortal<SystemPortalChild>>>,
    helper_path: Option<std::path::PathBuf>,
    desktop_entry_available: bool,
    linux_enabled: bool,
}

impl LinuxPortalHost {
    /// Create a portal supervisor for this host; probes desktop metadata on Linux only.
    #[must_use]
    pub fn new(env: &aiden_core::EnvSnapshot, helper_path: Option<std::path::PathBuf>) -> Self {
        let desktop_entry_available = cfg!(target_os = "linux")
            && aiden_voice::portal::linux_dictation_desktop_entry_available(env, |path| {
                std::path::Path::new(path).exists()
            });
        Self {
            portal: Arc::new(Mutex::new(aiden_voice::portal::LinuxDictationPortal::new())),
            helper_path,
            desktop_entry_available,
            linux_enabled: cfg!(target_os = "linux"),
        }
    }

    /// Create a portal supervisor with explicit Linux/desktop-entry overrides (for host tests).
    #[must_use]
    pub fn with_platform_override(
        linux_enabled: bool,
        desktop_entry_available: bool,
        helper_path: Option<std::path::PathBuf>,
    ) -> Self {
        Self {
            portal: Arc::new(Mutex::new(aiden_voice::portal::LinuxDictationPortal::new())),
            helper_path,
            desktop_entry_available,
            linux_enabled,
        }
    }

    /// Whether enabling hold-to-talk requires an asynchronous portal bind on this host.
    #[must_use]
    pub fn needs_bind(&self) -> bool {
        self.linux_enabled && !self.active()
    }

    /// `linuxDictationHoldSetupAvailable`'s host half: the helper is installed and desktop metadata
    /// for the GlobalShortcuts portal is discoverable.
    #[must_use]
    pub fn setup_available(&self) -> bool {
        self.linux_enabled && self.desktop_entry_available && self.helper_path.is_some()
    }

    /// `linuxDictationHoldTriggerDescription`: the shortcut the desktop assigned while bound.
    #[must_use]
    pub fn trigger_description(&self) -> Option<String> {
        let portal = self.portal.lock().unwrap_or_else(PoisonError::into_inner);
        match portal.bind_outcome() {
            aiden_voice::portal::BindOutcome::Bound { trigger_description } if portal.active() => {
                trigger_description.clone()
            }
            _ => None,
        }
    }

    /// Whether a portal shortcut session is currently bound.
    #[must_use]
    pub fn active(&self) -> bool {
        self.portal.lock().unwrap_or_else(PoisonError::into_inner).active()
    }

    /// Drain pending [`aiden_voice::portal::PortalEvent`]s emitted by the helper.
    pub fn drain_events(&self) -> Vec<aiden_voice::portal::PortalEvent> {
        self.portal.lock().unwrap_or_else(PoisonError::into_inner).drain_events()
    }

    /// Close any active portal session.
    pub fn close(&self) {
        self.portal.lock().unwrap_or_else(PoisonError::into_inner).close();
    }

    fn validate_bind_prereqs(&self) -> Result<Option<std::path::PathBuf>, String> {
        if !self.linux_enabled {
            return Ok(None);
        }
        if !self.desktop_entry_available {
            return Err("Install the Aiden Agent desktop entry to use Linux hold-to-talk shortcuts.".into());
        }
        let Some(helper) = &self.helper_path else {
            return Err("Linux GlobalShortcuts portal helper is unavailable.".into());
        };
        Ok(Some(helper.clone()))
    }

    /// Start binding the portal helper synchronously (prefer [`Self::start_bind_async`] on the UI
    /// thread so the window never blocks on portal approval).
    ///
    /// # Errors
    /// Returns an error if the helper cannot be spawned or the portal does not bind.
    #[allow(clippy::disallowed_methods, reason = "process.env: the helper needs the session's desktop bus address")]
    pub fn bind_sync(&self) -> Result<(), String> {
        let Some(helper) = self.validate_bind_prereqs()? else {
            return Ok(());
        };
        self.bind_helper_with_timeout(&helper, None, &std::env::vars().collect(), PORTAL_BIND_TIMEOUT_MS)
    }

    /// Starts binding the portal helper off the calling thread and delivers the result to `on_done`.
    /// The desktop's dialog opens on `preferred_trigger`, which the person can change there.
    /// Uses TS's 120 s user-approval timeout ([`PORTAL_BIND_TIMEOUT_MS`]).
    #[allow(clippy::disallowed_methods, reason = "process.env: the helper needs the session's desktop bus address")]
    pub fn start_bind_async(
        self: &Arc<Self>,
        preferred_trigger: Option<String>,
        on_done: impl FnOnce(Result<(), String>) + Send + 'static,
    ) {
        let environment: BTreeMap<String, String> = std::env::vars().collect();
        self.start_bind_async_with(preferred_trigger, environment, PORTAL_BIND_TIMEOUT_MS, on_done);
    }

    /// [`Self::start_bind_async`] with explicit environment and timeout (for deterministic tests).
    pub fn start_bind_async_with(
        self: &Arc<Self>,
        preferred_trigger: Option<String>,
        environment: BTreeMap<String, String>,
        timeout_ms: u64,
        on_done: impl FnOnce(Result<(), String>) + Send + 'static,
    ) {
        self.start_bind_async_with_spawner(preferred_trigger, environment, timeout_ms, on_done, |task| {
            std::thread::Builder::new().name("aiden-portal-bind".to_owned()).spawn(task).map(|_| ())
        });
    }

    /// Testable core of [`Self::start_bind_async_with`]: if spawning the background bind thread
    /// fails, `on_done` is invoked synchronously with `Err(...)` so callers never leak pending
    /// bind counts or keep polling forever.
    pub(crate) fn start_bind_async_with_spawner(
        self: &Arc<Self>,
        preferred_trigger: Option<String>,
        environment: BTreeMap<String, String>,
        timeout_ms: u64,
        on_done: impl FnOnce(Result<(), String>) + Send + 'static,
        spawner: impl FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<()>,
    ) {
        type BindDoneCallback = Box<dyn FnOnce(Result<(), String>) + Send>;
        let host = Arc::clone(self);
        let on_done: Arc<Mutex<Option<BindDoneCallback>>> = Arc::new(Mutex::new(Some(Box::new(on_done))));
        let cb = Arc::clone(&on_done);
        let spawn_result = spawner(Box::new(move || {
            let result = match host.validate_bind_prereqs() {
                Ok(Some(helper)) => {
                    host.bind_helper_with_timeout(&helper, preferred_trigger.as_deref(), &environment, timeout_ms)
                }
                Ok(None) => Ok(()),
                Err(err) => Err(err),
            };
            if let Some(done) = cb.lock().unwrap_or_else(PoisonError::into_inner).take() {
                done(result);
            }
        }));
        if let Err(err) = spawn_result
            && let Some(done) = on_done.lock().unwrap_or_else(PoisonError::into_inner).take()
        {
            done(Err(format!("Could not start Linux portal bind thread: {err}")));
        }
    }

    /// Start `helper` and wait for its first answer (default 5 s cap for legacy direct callers).
    #[cfg_attr(not(test), allow(dead_code))]
    fn bind_helper(&self, helper: &std::path::Path, environment: &BTreeMap<String, String>) -> Result<(), String> {
        self.bind_helper_with_timeout(helper, None, environment, 5_000)
    }

    /// Start `helper` and wait up to `timeout_ms` for its first answer, cancelling immediately if
    /// [`Self::close`] or a newer bind supersedes `generation`.
    fn bind_helper_with_timeout(
        &self,
        helper: &std::path::Path,
        preferred_trigger: Option<&str>,
        environment: &BTreeMap<String, String>,
        timeout_ms: u64,
    ) -> Result<(), String> {
        let mut child = portal_helper_command(helper, preferred_trigger, environment)
            .spawn()
            .map_err(|e| format!("Could not start Linux portal helper: {e}"))?;
        let stdout = child.stdout.take();
        let generation = {
            let mut portal = self.portal.lock().unwrap_or_else(PoisonError::into_inner);
            portal.begin_bind(|| Ok(SystemPortalChild { child: Some(child) }))
        };
        if let Some(mut stdout) = stdout {
            let portal = Arc::clone(&self.portal);
            std::thread::spawn(move || {
                // Bounded chunk reads prevent a misbehaving helper without newlines from OOMing
                // the desktop process; `feed_stdout` enforces TS's 4096-byte fail-closed line cap.
                let mut buf = [0u8; MAX_PORTAL_LINE_BYTES];
                let mut carry: Vec<u8> = Vec::new();
                loop {
                    match stdout.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            carry.extend_from_slice(&buf[..n]);
                            let valid_up_to = match std::str::from_utf8(&carry) {
                                Ok(_) => carry.len(),
                                Err(err) if err.error_len().is_none() => err.valid_up_to(),
                                Err(_) => {
                                    // Invalid UTF-8: feed lossy and clear so feed_stdout fails closed.
                                    let lossy = String::from_utf8_lossy(&carry).into_owned();
                                    carry.clear();
                                    let mut guard = portal.lock().unwrap_or_else(PoisonError::into_inner);
                                    guard.feed_stdout(generation, &lossy);
                                    if guard.generation() != generation {
                                        return;
                                    }
                                    continue;
                                }
                            };
                            if valid_up_to > 0 {
                                let chunk = String::from_utf8_lossy(&carry[..valid_up_to]).into_owned();
                                carry.drain(..valid_up_to);
                                let mut guard = portal.lock().unwrap_or_else(PoisonError::into_inner);
                                guard.feed_stdout(generation, &chunk);
                                if guard.generation() != generation {
                                    return;
                                }
                            } else if carry.len() > MAX_PORTAL_LINE_BYTES {
                                let mut guard = portal.lock().unwrap_or_else(PoisonError::into_inner);
                                guard.on_exit(generation);
                                return;
                            }
                        }
                        Err(_) => break,
                    }
                }
                portal.lock().unwrap_or_else(PoisonError::into_inner).on_exit(generation);
            });
        }
        let (_keep, tick) = channel::<()>();
        let poll_ms: u64 = 50;
        let steps = timeout_ms.div_ceil(poll_ms).max(1);
        for _ in 0..steps {
            let (outcome, gen_mismatch) = {
                let guard = self.portal.lock().unwrap_or_else(PoisonError::into_inner);
                (guard.bind_outcome().clone(), guard.generation() != generation)
            };
            match (outcome, gen_mismatch) {
                (aiden_voice::portal::BindOutcome::Failed(err), _) => return Err(err),
                (aiden_voice::portal::BindOutcome::Bound { .. }, false) => return Ok(()),
                (_, true) => return Err("Desktop shortcut session closed.".into()),
                (aiden_voice::portal::BindOutcome::Pending, false) => {
                    // Nothing is ever sent: the timeout is the 50 ms poll interval.
                    tick.recv_timeout(Duration::from_millis(poll_ms)).ok();
                }
            }
        }
        self.portal.lock().unwrap_or_else(PoisonError::into_inner).on_timeout(generation);
        Err("GlobalShortcuts portal permission request timed out.".into())
    }
}

/// [`aiden_voice::hold_settings::HoldPortal`] adapter over [`LinuxPortalHost`].
#[derive(Clone)]
pub struct DesktopHoldPortal {
    portal: Arc<LinuxPortalHost>,
}

impl DesktopHoldPortal {
    /// Wrap `portal` for [`aiden_voice::hold_settings::DictationHoldSettingsTransaction`].
    #[must_use]
    pub const fn new(portal: Arc<LinuxPortalHost>) -> Self {
        Self { portal }
    }
}

impl aiden_voice::hold_settings::HoldPortal for DesktopHoldPortal {
    fn active(&self) -> bool {
        self.portal.active()
    }

    async fn bind(&self) -> Result<(), String> {
        self.portal.bind_sync()
    }

    async fn disable(&self) {
        self.portal.close();
    }
}

/// Runs a single synchronous future to completion without a runtime (used for the
/// non-blocking `DictationHoldSettingsTransaction::apply` call in Settings).
pub fn block_on_ready<F: std::future::Future>(future: F) -> F::Output {
    use std::task::{Context, Poll, Waker};
    let mut cx = Context::from_waker(Waker::noop());
    let mut future = std::pin::pin!(future);
    loop {
        if let Poll::Ready(out) = future.as_mut().poll(&mut cx) {
            return out;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts(stdin: Option<&str>, timeout_ms: u64) -> LinuxRunOptions {
        LinuxRunOptions { stdin: stdin.map(str::to_owned), env: None, timeout_ms }
    }

    #[cfg(unix)]
    #[test]
    fn a_tool_runs_without_a_shell_and_reports_its_exit_and_output() {
        let result = run_linux_tool("/bin/cat", &[], &opts(Some("typed text"), 5_000));
        assert_eq!(result, LinuxRunResult::Exit { code: Some(0), stdout: "typed text".into(), stderr: String::new() });
        // No shell: metacharacters reach the program as plain arguments.
        let result = run_linux_tool("/bin/echo", &["$HOME;ls".to_owned()], &opts(None, 5_000));
        assert!(matches!(result, LinuxRunResult::Exit { code: Some(0), ref stdout, .. } if stdout == "$HOME;ls\n"));
    }

    #[cfg(unix)]
    #[test]
    fn a_tool_that_hangs_is_killed_at_its_timeout() {
        let result = run_linux_tool("/bin/sleep", &["5".to_owned()], &opts(None, 100));
        assert_eq!(result, LinuxRunResult::Timeout);
    }

    #[test]
    fn a_missing_tool_is_a_spawn_error() {
        let result = run_linux_tool("/nonexistent/xdotool", &[], &opts(None, 1_000));
        assert!(matches!(result, LinuxRunResult::SpawnError(_)));
    }

    #[cfg(unix)]
    #[test]
    fn output_past_the_limit_is_cut_but_still_drained() {
        let big = "x".repeat(OUTPUT_LIMIT * 3);
        let LinuxRunResult::Exit { code, stdout, .. } = run_linux_tool("/bin/cat", &[], &opts(Some(&big), 5_000))
        else {
            panic!("cat exits");
        };
        assert_eq!(code, Some(0));
        assert_eq!(stdout.len(), OUTPUT_LIMIT);
    }

    #[test]
    fn the_clipboard_goes_through_the_sessions_own_tools() {
        let mut env = BTreeMap::new();
        env.insert("WAYLAND_DISPLAY".to_owned(), "wayland-0".to_owned());
        let all = |_: &str| true;
        let ((read, read_args), (write, write_args)) =
            clipboard_commands(&env, ClipboardKind::Selection, all).expect("wayland tools");
        assert_eq!((read.as_str(), read_args), ("wl-paste", vec!["--no-newline".to_owned(), "--primary".to_owned()]));
        assert_eq!((write.as_str(), write_args), ("wl-copy", vec!["--primary".to_owned()]));

        let x11 = BTreeMap::from([("DISPLAY".to_owned(), ":0".to_owned())]);
        let ((read, read_args), _) = clipboard_commands(&x11, ClipboardKind::Clipboard, all).expect("xclip");
        assert_eq!((read.as_str(), read_args.join(" ")), ("xclip", "-selection clipboard -o".to_owned()));
        let only_xsel = |n: &str| n == "xsel";
        let (_, (write, write_args)) = clipboard_commands(&x11, ClipboardKind::Clipboard, only_xsel).expect("xsel");
        assert_eq!((write.as_str(), write_args.join(" ")), ("xsel", "--clipboard --input".to_owned()));
        assert!(clipboard_commands(&x11, ClipboardKind::Clipboard, |_| false).is_none());
    }

    /// A stand-in for `aiden-global-shortcuts-portal` that keeps its command line: anything but
    /// `bind` exits 6 in silence, like the real helper. `body` runs once it is started properly.
    #[cfg(unix)]
    fn portal_helper(dir: &std::path::Path, body: &str) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt as _;
        let helper = dir.join("aiden-global-shortcuts-portal");
        let script = format!("#!/bin/sh\n[ \"$1\" = bind ] || exit 6\ncd '{}'\n{body}\n", dir.display());
        std::fs::write(&helper, script).expect("write the helper");
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).expect("make it executable");
        helper
    }

    #[cfg(unix)]
    fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
        let (_keep, tick) = channel::<()>();
        for _ in 0..1_000 {
            if done() {
                return;
            }
            tick.recv_timeout(POLL).ok();
        }
        panic!("{what} never happened");
    }

    #[cfg(unix)]
    #[test]
    fn the_portal_helper_is_started_to_bind_with_only_the_desktop_bus() {
        let dir = tempfile::tempdir().expect("temp dir");
        let helper = portal_helper(
            dir.path(),
            "env > seen\necho '{\"type\":\"bound\",\"triggerDescription\":\"Ctrl+D\"}'\n\
             echo '{\"type\":\"activated\"}'\necho '{\"type\":\"deactivated\"}'\nread -r _",
        );
        let environment = BTreeMap::from([
            ("DBUS_SESSION_BUS_ADDRESS".to_owned(), "unix:path=/run/user/1000/bus".to_owned()),
            ("OPENAI_API_KEY".to_owned(), "private".to_owned()),
            ("LD_PRELOAD".to_owned(), "/tmp/hook.so".to_owned()),
        ]);
        let host = LinuxPortalHost::with_platform_override(true, true, None);
        assert_eq!(host.bind_helper(&helper, &environment), Ok(()));
        assert!(host.active());

        let seen = std::fs::read_to_string(dir.path().join("seen")).expect("the helper's environment");
        assert!(seen.lines().any(|line| line == "DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1000/bus"), "{seen}");
        assert!(!seen.contains("OPENAI_API_KEY") && !seen.contains("LD_PRELOAD"), "{seen}");

        let mut events = Vec::new();
        wait_until("the press and release", || {
            events.extend(host.drain_events());
            events.len() == 2
        });
        assert_eq!(
            events,
            [aiden_voice::portal::PortalEvent::Activated, aiden_voice::portal::PortalEvent::Deactivated]
        );
        host.close();
        assert!(!host.active());
    }

    #[cfg(unix)]
    #[test]
    fn a_portal_helper_that_refuses_or_ends_leaves_no_shortcut() {
        let dir = tempfile::tempdir().expect("temp dir");
        let host = LinuxPortalHost::with_platform_override(true, true, None);
        // GNOME Shell, a rejected registration and a declined dialog all answer with an error.
        let refused = portal_helper(dir.path(), "echo '{\"type\":\"error\",\"code\":\"cancelled\"}'\nexit 2");
        assert!(host.bind_helper(&refused, &BTreeMap::new()).is_err());
        assert!(!host.active());
        assert!(host.drain_events().is_empty());

        // The desktop ends a bound session: the shortcut is lost once.
        let ended = portal_helper(
            dir.path(),
            "echo '{\"type\":\"bound\",\"triggerDescription\":\"\"}'\n\
             while [ ! -e end ]; do sleep 0.05; done\necho '{\"type\":\"error\",\"code\":\"unavailable\"}'\nexit 2",
        );
        assert_eq!(host.bind_helper(&ended, &BTreeMap::new()), Ok(()));
        std::fs::write(dir.path().join("end"), "").expect("end the session");
        wait_until("the lost session", || !host.active());
        assert_eq!(host.drain_events(), [aiden_voice::portal::PortalEvent::Lost]);
    }

    #[cfg(unix)]
    #[test]
    fn closing_the_portal_lets_the_helper_end_its_session_and_kills_one_that_does_not() {
        let dir = tempfile::tempdir().expect("temp dir");
        let host = LinuxPortalHost::with_platform_override(true, true, None);
        let bound = "echo $$ > pid\necho '{\"type\":\"bound\",\"triggerDescription\":\"\"}'";
        let polite = portal_helper(
            dir.path(),
            &format!("trap 'echo closed > session; exit 0' TERM\n{bound}\nwhile :; do sleep 0.05; done"),
        );
        assert_eq!(host.bind_helper(&polite, &BTreeMap::new()), Ok(()));
        host.close();
        wait_until("the helper's own cleanup", || dir.path().join("session").exists());

        let stubborn = portal_helper(dir.path(), &format!("trap '' TERM\n{bound}\nwhile :; do sleep 0.05; done"));
        assert_eq!(host.bind_helper(&stubborn, &BTreeMap::new()), Ok(()));
        let pid = std::fs::read_to_string(dir.path().join("pid")).expect("the helper's pid");
        let pid = rustix::process::Pid::from_raw(pid.trim().parse().expect("a pid")).expect("a live pid");
        host.close();
        wait_until("the forced stop", || rustix::process::test_kill_process(pid).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn oversized_portal_stdout_line_fails_closed_without_unbounded_buffering() {
        let dir = tempfile::tempdir().expect("temp dir");
        // Emit >4096 bytes with no newline and keep the pipe open: must fail closed promptly.
        let flood = portal_helper(dir.path(), "head -c 8192 /dev/zero | tr '\\0' 'x'\nwhile :; do sleep 0.05; done");
        let host = LinuxPortalHost::with_platform_override(true, true, Some(flood));
        let err =
            host.bind_helper_with_timeout(host.helper_path.as_deref().expect("helper"), None, &BTreeMap::new(), 2_000);
        assert_eq!(err, Err("Invalid desktop shortcut response.".into()));
        assert!(!host.active());
    }

    #[cfg(unix)]
    #[test]
    fn start_bind_async_runs_off_calling_thread_and_cancels_promptly_on_close() {
        let dir = tempfile::tempdir().expect("temp dir");
        // Helper waits for a file before answering `bound`, proving caller returns immediately.
        let slow = portal_helper(
            dir.path(),
            "printf '%s ' \"$@\" > args\nwhile [ ! -e go ]; do sleep 0.02; done\necho '{\"type\":\"bound\",\"triggerDescription\":\"Super+D\"}'\nread -r _",
        );
        let host = Arc::new(LinuxPortalHost::with_platform_override(true, true, Some(slow)));
        let (done_tx, done_rx) = channel();
        host.start_bind_async_with(Some("CTRL+SHIFT+d".to_owned()), BTreeMap::new(), 5_000, move |res| {
            done_tx.send(res).ok();
        });
        // While `go` does not exist, caller returned immediately and bind is still pending.
        assert!(done_rx.try_recv().is_err());
        assert!(!host.active());
        std::fs::write(dir.path().join("go"), "").expect("unblock helper");
        let outcome = done_rx.recv_timeout(Duration::from_secs(2)).expect("async bind completes");
        assert_eq!(outcome, Ok(()));
        assert!(host.active());
        let args = std::fs::read_to_string(dir.path().join("args")).expect("the helper's arguments");
        assert_eq!(args, "bind CTRL+SHIFT+d ");
        assert_eq!(host.trigger_description().as_deref(), Some("Super+D"));
        host.close();
        assert!(!host.active());
        assert_eq!(host.trigger_description(), None);

        // Closing while a second bind is pending cancels it immediately (well under timeout).
        let stalled = portal_helper(dir.path(), "while :; do sleep 0.05; done");
        let host2 = Arc::new(LinuxPortalHost::with_platform_override(true, true, Some(stalled)));
        let (done2_tx, done2_rx) = channel();
        host2.start_bind_async_with(None, BTreeMap::new(), 60_000, move |res| {
            done2_tx.send(res).ok();
        });
        // Give the background thread a moment to enter begin_bind, then close.
        let (_k, tick) = channel::<()>();
        tick.recv_timeout(Duration::from_millis(80)).ok();
        host2.close();
        let cancelled = done2_rx.recv_timeout(Duration::from_secs(2)).expect("close cancels pending bind promptly");
        assert!(cancelled.is_err());
        assert!(!host2.active());
    }

    #[cfg(unix)]
    #[test]
    fn live_linux_paste_deps_runs_injected_wayland_tools_without_shell() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().expect("temp dir");
        let bin = dir.path().join("bin");
        std::fs::create_dir_all(&bin).expect("bin dir");
        let log = dir.path().join("typed.txt");
        let wtype = bin.join("wtype");
        std::fs::write(&wtype, format!("#!/bin/sh\ncat > '{}'\n", log.display())).expect("write wtype");
        std::fs::set_permissions(&wtype, std::fs::Permissions::from_mode(0o755)).expect("chmod wtype");

        let env = BTreeMap::from([
            ("PATH".to_owned(), bin.display().to_string()),
            ("XDG_SESSION_TYPE".to_owned(), "wayland".to_owned()),
            ("WAYLAND_DISPLAY".to_owned(), "wayland-0".to_owned()),
            ("XDG_CURRENT_DESKTOP".to_owned(), "sway".to_owned()),
        ]);
        let clock: Arc<dyn Clock> = Arc::new(aiden_core::FakeClock::new(10_000));
        let paster = SharedLinuxPaster::with_deps(LiveLinuxPasteDeps::with_env(clock, env));
        let status = paster.status();
        assert_eq!(status.tool, Some(aiden_voice::paste_linux::LinuxPasteTool::Wtype));
        let delivery = paster.deliver("hello $(uname)", DictationLinuxPasteMethod::Type);
        assert_eq!(delivery.outcome, aiden_voice::paste::PasteOutcome::Pasted);
        assert_eq!(std::fs::read_to_string(&log).expect("typed output"), "hello $(uname)");
    }

    #[test]
    fn start_bind_async_handles_thread_spawn_failure_without_leaking_pending_state() {
        let host = Arc::new(LinuxPortalHost::with_platform_override(true, true, None));
        let (done_tx, done_rx) = channel();
        host.start_bind_async_with_spawner(
            None,
            BTreeMap::new(),
            5_000,
            move |res| {
                done_tx.send(res).ok();
            },
            |_| Err(std::io::Error::new(std::io::ErrorKind::WouldBlock, "EAGAIN")),
        );
        let outcome = done_rx.try_recv().expect("spawn failure must invoke on_done synchronously");
        assert!(
            outcome.as_ref().is_err_and(|e| e.contains("Could not start Linux portal bind thread")),
            "unexpected outcome: {outcome:?}"
        );
        assert!(!host.active());
    }
}
