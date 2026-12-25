//! port-of: main/services/linux-dictation-portal.test.ts
//!
//! Live wiring for Linux dictation paste (`main/services/dictation-paste-linux.ts`): a PATH probe
//! on the real filesystem, keystroke tools (xdotool, wtype, dotool, ydotool) started without a
//! shell, and the clipboard. The decisions (tool order, chords, typing, the delayed clipboard
//! restore) are `aiden_voice::paste_linux::LinuxPaster`'s; this file is only the OS boundary.
//!
//! The clipboard goes through the session's own tools (`wl-copy`/`wl-paste` on Wayland, `xclip`,
//! else `xsel`, on X11) and, without them, through Aiden's own clipboard, as Electron's `clipboard`
//! does. Only the tools can write the primary selection.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use aiden_core::Clock;
use aiden_core::spawn_lock::SpawnLocked as _;
use aiden_voice::paste::PasteDeliveryResult;
use aiden_voice::paste_linux::{
    ClipboardKind, KEY_TOOL_TIMEOUT_MS, LinuxPasteDeps, LinuxPaster, LinuxRunOptions, LinuxRunResult, wl_copy_command,
};
use aiden_voice::portal::{BindOutcome, LinuxDictationPortal, PortalChild, PortalEvent};
use aiden_voice::preferences::DictationLinuxPasteMethod;

/// `OUTPUT_LIMIT`: at most 16 KiB of a tool's stdout/stderr is kept.
pub const OUTPUT_LIMIT: usize = 16 * 1024;
const CLIPBOARD_TIMEOUT_MS: u64 = 2_000;
const POLL: Duration = Duration::from_millis(10);

/// `runLinuxTool`: starts `file` with `args` directly (no shell), feeds `stdin`, keeps at most
/// [`OUTPUT_LIMIT`] of each stream and kills the child (SIGKILL) when `timeout_ms` passes.
pub fn run_linux_tool(file: &str, args: &[String], options: &LinuxRunOptions) -> LinuxRunResult {
    run_tool(file, args, options, OUTPUT_LIMIT)
}

/// [`run_linux_tool`] that keeps at most `limit` of each stream.
fn run_tool(file: &str, args: &[String], options: &LinuxRunOptions, limit: usize) -> LinuxRunResult {
    let mut command = Command::new(file);
    command.args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    if let Some(env) = &options.env {
        command.envs(env);
    }
    let mut child = match command.spawn_locked() {
        Ok(child) => child,
        Err(error) => return LinuxRunResult::SpawnError(error.to_string()),
    };
    let reader = move |stream: Option<Box<dyn Read + Send>>| {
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
                    let room = limit.saturating_sub(out.len());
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
            // `close`: the tool ended and nothing it started still holds its output.
            Ok(Some(done)) if stdout.is_finished() && stderr.is_finished() => {
                status = Some(done);
                break;
            }
            Ok(_) => {
                let _timed_out = tick.recv_timeout(POLL).is_err();
            }
            Err(error) => return LinuxRunResult::SpawnError(error.to_string()),
        }
    }
    let Some(status) = status else {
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

fn is_wayland(env: &BTreeMap<String, String>) -> bool {
    env.get("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
        || env.get("XDG_SESSION_TYPE").is_some_and(|v| v.eq_ignore_ascii_case("wayland"))
}

/// A clipboard tool's `(program, args)`, `wayland` before the X11 ones.
fn clipboard_tool(
    env: &BTreeMap<String, String>,
    has: impl Fn(&str) -> bool,
    wayland: (&str, Vec<&str>),
    x11: [(&str, Vec<&str>); 2],
) -> Option<ToolCommand> {
    let [xclip, xsel] = x11;
    [is_wayland(env).then_some(wayland), Some(xclip), Some(xsel)]
        .into_iter()
        .flatten()
        .find(|(program, _)| has(program))
        .map(|(program, args)| (program.to_owned(), args.into_iter().map(str::to_owned).collect()))
}

/// The clipboard tool that prints this buffer in this session.
#[must_use]
pub fn clipboard_read_command(
    env: &BTreeMap<String, String>,
    kind: ClipboardKind,
    has: impl Fn(&str) -> bool,
) -> Option<ToolCommand> {
    let (wayland, selection, flag) = match kind {
        ClipboardKind::Clipboard => (vec!["--no-newline"], "clipboard", "--clipboard"),
        ClipboardKind::Selection => (vec!["--no-newline", "--primary"], "primary", "--primary"),
    };
    let x11 = [("xclip", vec!["-selection", selection, "-o"]), ("xsel", vec![flag, "--output"])];
    clipboard_tool(env, has, ("wl-paste", wayland), x11)
}

/// The clipboard tool that takes `text` for this buffer from its stdin in this session.
#[must_use]
pub fn clipboard_write_command(
    env: &BTreeMap<String, String>,
    kind: ClipboardKind,
    text: &str,
    has: impl Fn(&str) -> bool,
) -> Option<ToolCommand> {
    let (selection, flag) = match kind {
        ClipboardKind::Clipboard => ("clipboard", "--clipboard"),
        ClipboardKind::Selection => ("primary", "--primary"),
    };
    let (wl_copy, _) = wl_copy_command(text, kind == ClipboardKind::Selection);
    let wayland = wl_copy.iter().map(String::as_str).collect();
    let x11 = [("xclip", vec!["-selection", selection, "-i"]), ("xsel", vec![flag, "--input"])];
    clipboard_tool(env, has, ("wl-copy", wayland), x11)
}

/// Aiden's own clipboard (Electron's `clipboard`), for a session without clipboard tools.
pub trait AppClipboard: Send {
    /// The text in the buffer, `None` when there is none.
    fn read(&self, kind: ClipboardKind) -> Option<String>;
    /// Whether the desktop took `text` for the clipboard.
    fn write(&mut self, text: &str) -> bool;
}

/// The clipboard of the windowing system, through Rune. It answers once the desktop has.
struct RuneClipboard;

impl AppClipboard for RuneClipboard {
    fn read(&self, kind: ClipboardKind) -> Option<String> {
        match kind {
            ClipboardKind::Clipboard => rune::clipboard::clipboard_read_format("text/plain;charset=utf-8")
                .or_else(|| rune::clipboard::clipboard_read_format("text/plain"))
                .map(|bytes| String::from_utf8_lossy(&bytes).into_owned()),
            ClipboardKind::Selection => rune::clipboard::clipboard_read_primary(),
        }
    }
    fn write(&mut self, text: &str) -> bool {
        rune::clipboard::clipboard_write_formats(rune::clipboard::ClipboardOffer::new().text(text)).is_ok()
    }
}

/// `createLinuxPaster`'s live deps.
pub struct LiveLinuxPasteDeps {
    clock: Arc<dyn Clock>,
    env_override: Option<BTreeMap<String, String>>,
    app_clipboard: Box<dyn AppClipboard>,
}

impl LiveLinuxPasteDeps {
    #[must_use]
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self { clock, env_override: None, app_clipboard: Box::new(RuneClipboard) }
    }

    /// Creates live deps with an injected environment and clipboard (for deterministic tests on any
    /// OS, which must not touch the host's clipboard).
    #[must_use]
    pub fn with_env(
        clock: Arc<dyn Clock>,
        env: BTreeMap<String, String>,
        app_clipboard: Box<dyn AppClipboard>,
    ) -> Self {
        Self { clock, env_override: Some(env), app_clipboard }
    }

    fn which(&self, name: &str) -> Option<String> {
        let env = self.env();
        aiden_voice::paste_linux::find_executables(env.get("PATH").map(String::as_str), &[name], is_executable_file)
            .remove(name)
    }
}

/// Runs a clipboard writer (`runWlCopy`) and says whether it took `text`. `wl-copy`, `xclip -i` and
/// `xsel --input` own the clipboard, then leave a child behind that serves it, so only the parent's
/// exit is waited for and nothing is captured.
fn run_clipboard_writer(path: &str, args: &[String], text: &str) -> bool {
    let Ok(mut child) =
        Command::new(path).args(args).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn_locked()
    else {
        return false;
    };
    if let Some(mut pipe) = child.stdin.take() {
        pipe.write_all(text.as_bytes()).ok();
    }
    for _ in 0..KEY_TOOL_TIMEOUT_MS / u64::try_from(POLL.as_millis()).unwrap_or(1) {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) => wait(POLL),
            Err(_) => return false,
        }
    }
    child.kill().ok();
    child.wait().ok();
    false
}

/// Blocks this thread for `duration`: nothing is ever sent on the channel.
fn wait(duration: Duration) {
    let (_keep, tick) = channel::<()>();
    tick.recv_timeout(duration).ok();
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
        let command = clipboard_read_command(&self.env(), kind, |n| self.which(n).is_some());
        if let Some((program, args)) = command {
            let path = self.which(&program).unwrap_or(program);
            let options = LinuxRunOptions { stdin: None, env: None, timeout_ms: CLIPBOARD_TIMEOUT_MS };
            // All of it: this is put back after the paste.
            if let LinuxRunResult::Exit { code: Some(0), stdout, .. } = run_tool(&path, &args, &options, usize::MAX) {
                return stdout;
            }
        }
        self.app_clipboard.read(kind).unwrap_or_default()
    }

    /// `createWaylandClipboardWriter`: a tool first (`wl-copy` works while Aiden is not focused),
    /// then Aiden's own clipboard.
    fn write_clipboard(&mut self, text: &str, kind: ClipboardKind) -> bool {
        let command = clipboard_write_command(&self.env(), kind, text, |n| self.which(n).is_some());
        if let Some((program, args)) = command {
            let path = self.which(&program).unwrap_or(program);
            if run_clipboard_writer(&path, &args, text) {
                return true;
            }
        }
        kind == ClipboardKind::Clipboard && self.app_clipboard.write(text)
    }

    fn sleep(&mut self, delay_ms: u64) {
        wait(Duration::from_millis(delay_ms));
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
    ///
    /// # Errors
    /// No clipboard took the transcript; see [`LinuxPaster::deliver`].
    pub fn deliver(&self, text: &str, method: DictationLinuxPasteMethod) -> Result<PasteDeliveryResult, String> {
        let mut paster = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let result = paster.deliver(text, method);
        if let Some(delay) = paster.pending_restore_delay_ms() {
            let shared = Arc::clone(&self.0);
            std::thread::spawn(move || {
                wait(Duration::from_millis(delay));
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
        for _ in 0..PORTAL_STOP_GRACE.as_millis() / POLL.as_millis() {
            if !matches!(child.try_wait(), Ok(None)) {
                return;
            }
            wait(POLL);
        }
        child.kill().ok();
        child.wait().ok();
    });
}

/// Helper process handle for [`LinuxDictationPortal`]. Stopping it ends its stdin, asks it to leave
/// (SIGTERM, so it closes its desktop session) and hands it to a reaper that kills it if it stays.
pub struct SystemPortalChild(std::process::Child);

impl PortalChild for SystemPortalChild {
    fn stop(self) {
        let Self(mut child) = self;
        drop(child.stdin.take());
        #[cfg(unix)]
        rustix::process::kill_process(rustix::process::Pid::from_child(&child), rustix::process::Signal::TERM).ok();
        reap_portal_helper(child);
    }
}

/// Live Linux XDG GlobalShortcuts portal supervisor backed by
/// [`LinuxDictationPortal`].
pub struct LinuxPortalHost {
    portal: Arc<Mutex<LinuxDictationPortal<SystemPortalChild>>>,
    inbox: Arc<PortalInbox>,
    helper_path: Option<std::path::PathBuf>,
    desktop_entry_available: bool,
    linux_enabled: bool,
}

/// What the helper reported and the app has not handled yet, with the time each event arrived.
#[derive(Default)]
struct PortalInbox {
    events: Mutex<Vec<(PortalEvent, u64)>>,
    app: OnceLock<PortalListener>,
}

/// The app's clock and how to wake it: it may be idle in the background when the chord is pressed.
struct PortalListener {
    clock: Arc<dyn Clock>,
    wake: Box<dyn Fn() + Send + Sync>,
}

impl PortalInbox {
    /// Moves what `portal` just reported into the inbox and wakes the app for it.
    fn take_from(&self, portal: &mut LinuxDictationPortal<SystemPortalChild>) {
        let events = portal.drain_events();
        if events.is_empty() {
            return;
        }
        let app = self.app.get();
        let at = app.map_or(0, |app| u64::try_from(app.clock.now_ms()).unwrap_or_default());
        lock(&self.events).extend(events.into_iter().map(|event| (event, at)));
        if let Some(app) = app {
            (app.wake)();
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl LinuxPortalHost {
    /// Create a portal supervisor for this host; probes desktop metadata on Linux only.
    #[must_use]
    pub fn new(env: &aiden_core::EnvSnapshot, helper_path: Option<std::path::PathBuf>) -> Self {
        let linux = cfg!(target_os = "linux");
        let desktop_entry_available = linux
            && aiden_voice::portal::linux_dictation_desktop_entry_available(env, |path| {
                std::path::Path::new(path).exists()
            });
        Self::with_platform_override(linux, desktop_entry_available, helper_path)
    }

    /// Create a portal supervisor with explicit Linux/desktop-entry overrides (for host tests).
    #[must_use]
    pub fn with_platform_override(
        linux_enabled: bool,
        desktop_entry_available: bool,
        helper_path: Option<std::path::PathBuf>,
    ) -> Self {
        Self {
            portal: Arc::new(Mutex::new(LinuxDictationPortal::new())),
            inbox: Arc::default(),
            helper_path,
            desktop_entry_available,
            linux_enabled,
        }
    }

    /// Stamps the desktop's presses and releases with `clock` and calls `wake` for each.
    pub fn listen(&self, clock: Arc<dyn Clock>, wake: impl Fn() + Send + Sync + 'static) {
        self.inbox.app.set(PortalListener { clock, wake: Box::new(wake) }).ok();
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
        let portal = lock(&self.portal);
        match portal.bind_outcome() {
            BindOutcome::Bound { trigger_description } if portal.active() => trigger_description.clone(),
            _ => None,
        }
    }

    /// Whether a portal shortcut session is currently bound.
    #[must_use]
    pub fn active(&self) -> bool {
        lock(&self.portal).active()
    }

    /// What the desktop reported since the last call, with when it arrived.
    pub fn drain_events(&self) -> Vec<(PortalEvent, u64)> {
        std::mem::take(&mut *lock(&self.inbox.events))
    }

    /// Close any active portal session and cancel a pending one. Presses that wait are dropped: the
    /// shortcut is no longer the desktop's.
    pub fn close(&self) {
        let mut portal = lock(&self.portal);
        portal.close();
        lock(&self.inbox.events).retain(|(event, _)| *event == PortalEvent::Lost);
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
        // A newer choice replaces a bind that is still asking. Closing the portal before the thread
        // runs cancels this one too.
        self.close();
        let ticket = lock(&self.portal).generation();
        let on_done: Arc<Mutex<Option<BindDoneCallback>>> = Arc::new(Mutex::new(Some(Box::new(on_done))));
        let cb = Arc::clone(&on_done);
        let spawn_result = spawner(Box::new(move || {
            let result = match host.validate_bind_prereqs() {
                Ok(Some(helper)) => {
                    host.bind_helper(&helper, preferred_trigger.as_deref(), &environment, (timeout_ms, ticket))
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

    /// Start `helper` and wait up to `timeout_ms` for its first answer, cancelling immediately if
    /// [`Self::close`] or a newer bind supersedes `generation`.
    fn bind_helper(
        &self,
        helper: &std::path::Path,
        preferred_trigger: Option<&str>,
        environment: &BTreeMap<String, String>,
        (timeout_ms, ticket): (u64, u64),
    ) -> Result<(), String> {
        let (stdout, generation) = {
            let mut portal = lock(&self.portal);
            if portal.generation() != ticket {
                return Err("Desktop shortcut setup was cancelled.".into());
            }
            let mut child = portal_helper_command(helper, preferred_trigger, environment)
                .spawn_locked()
                .map_err(|e| format!("Could not start Linux portal helper: {e}"))?;
            (child.stdout.take(), portal.begin_bind(|| Ok(SystemPortalChild(child))))
        };
        if let Some(mut stdout) = stdout {
            let (portal, inbox) = (Arc::clone(&self.portal), Arc::clone(&self.inbox));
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
                                    let mut guard = lock(&portal);
                                    guard.feed_stdout(generation, &lossy);
                                    inbox.take_from(&mut guard);
                                    if guard.generation() != generation {
                                        return;
                                    }
                                    continue;
                                }
                            };
                            if valid_up_to > 0 {
                                let chunk = String::from_utf8_lossy(&carry[..valid_up_to]).into_owned();
                                carry.drain(..valid_up_to);
                                let mut guard = lock(&portal);
                                guard.feed_stdout(generation, &chunk);
                                inbox.take_from(&mut guard);
                                if guard.generation() != generation {
                                    return;
                                }
                            } else if carry.len() > MAX_PORTAL_LINE_BYTES {
                                let mut guard = lock(&portal);
                                guard.on_exit(generation);
                                inbox.take_from(&mut guard);
                                return;
                            }
                        }
                        Err(_) => break,
                    }
                }
                let mut guard = lock(&portal);
                guard.on_exit(generation);
                inbox.take_from(&mut guard);
            });
        }
        let poll_ms: u64 = 50;
        let steps = timeout_ms.div_ceil(poll_ms).max(1);
        for _ in 0..steps {
            let (outcome, gen_mismatch) = {
                let guard = lock(&self.portal);
                (guard.bind_outcome().clone(), guard.generation() != generation)
            };
            match (outcome, gen_mismatch) {
                (BindOutcome::Failed(err), _) => return Err(err),
                (BindOutcome::Bound { .. }, false) => return Ok(()),
                (_, true) => return Err("Desktop shortcut session closed.".into()),
                (BindOutcome::Pending, false) => {
                    wait(Duration::from_millis(poll_ms));
                }
            }
        }
        lock(&self.portal).on_timeout(generation);
        Err("GlobalShortcuts portal permission request timed out.".into())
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
        // So is the wait for one that ended while a program it started keeps its output open.
        let left = ["-c".to_owned(), "sleep 5 & exit 0".to_owned()];
        assert_eq!(run_linux_tool("/bin/sh", &left, &opts(None, 100)), LinuxRunResult::Timeout);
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
        use ClipboardKind::{Clipboard, Selection};
        let line = |command: Option<ToolCommand>| {
            command.map(|(program, args)| [&[program][..], &args].concat().join(" ")).unwrap_or_default()
        };
        let wayland = BTreeMap::from([("WAYLAND_DISPLAY".to_owned(), "wayland-0".to_owned())]);
        let all = |_: &str| true;
        assert_eq!(line(clipboard_read_command(&wayland, Selection, all)), "wl-paste --no-newline --primary");
        assert_eq!(line(clipboard_write_command(&wayland, Selection, "hi", all)), "wl-copy --primary");
        // Either half of wl-clipboard works without the other.
        let only_copy = |n: &str| n == "wl-copy";
        assert_eq!(line(clipboard_write_command(&wayland, Clipboard, "hi", only_copy)), "wl-copy");
        assert_eq!(line(clipboard_read_command(&wayland, Clipboard, only_copy)), "");

        let x11 = BTreeMap::from([("DISPLAY".to_owned(), ":0".to_owned())]);
        assert_eq!(line(clipboard_read_command(&x11, Clipboard, all)), "xclip -selection clipboard -o");
        let only_xsel = |n: &str| n == "xsel";
        assert_eq!(line(clipboard_write_command(&x11, Clipboard, "hi", only_xsel)), "xsel --clipboard --input");
        assert_eq!(line(clipboard_write_command(&x11, Clipboard, "hi", |_| false)), "");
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

    /// Starts `helper` and waits for its first answer.
    #[cfg(unix)]
    fn bind(
        host: &LinuxPortalHost,
        helper: &std::path::Path,
        environment: &BTreeMap<String, String>,
    ) -> Result<(), String> {
        let ticket = lock(&host.portal).generation();
        host.bind_helper(helper, None, environment, (5_000, ticket))
    }

    #[cfg(unix)]
    fn reported(host: &LinuxPortalHost) -> Vec<PortalEvent> {
        host.drain_events().into_iter().map(|(event, _)| event).collect()
    }

    #[cfg(unix)]
    fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
        for _ in 0..1_000 {
            if done() {
                return;
            }
            wait(POLL);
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
        assert_eq!(bind(&host, &helper, &environment), Ok(()));
        assert!(host.active());

        let seen = std::fs::read_to_string(dir.path().join("seen")).expect("the helper's environment");
        assert!(seen.lines().any(|line| line == "DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1000/bus"), "{seen}");
        assert!(!seen.contains("OPENAI_API_KEY") && !seen.contains("LD_PRELOAD"), "{seen}");

        let mut events = Vec::new();
        wait_until("the press and release", || {
            events.extend(reported(&host));
            events.len() == 2
        });
        assert_eq!(events, [PortalEvent::Activated, PortalEvent::Deactivated]);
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
        assert!(bind(&host, &refused, &BTreeMap::new()).is_err());
        assert!(!host.active());
        assert!(host.drain_events().is_empty());

        // The desktop ends a bound session: the shortcut is lost once.
        let ended = portal_helper(
            dir.path(),
            "echo '{\"type\":\"bound\",\"triggerDescription\":\"\"}'\n\
             while [ ! -e end ] && [ -d \"$PWD\" ]; do sleep 0.05; done\necho '{\"type\":\"error\",\"code\":\"unavailable\"}'\nexit 2",
        );
        assert_eq!(bind(&host, &ended, &BTreeMap::new()), Ok(()));
        std::fs::write(dir.path().join("end"), "").expect("end the session");
        wait_until("the lost session", || !host.active());
        assert_eq!(reported(&host), [PortalEvent::Lost]);
    }

    /// ts: closing a helper that ignores graceful shutdown escalates to SIGKILL
    #[cfg(unix)]
    #[test]
    fn closing_the_portal_lets_the_helper_end_its_session_and_kills_one_that_does_not() {
        let dir = tempfile::tempdir().expect("temp dir");
        let host = LinuxPortalHost::with_platform_override(true, true, None);
        let bound = "echo $$ > pid\necho '{\"type\":\"bound\",\"triggerDescription\":\"\"}'";
        let polite = portal_helper(
            dir.path(),
            &format!("trap 'echo closed > session; exit 0' TERM\n{bound}\nwhile [ -d \"$PWD\" ]; do sleep 0.05; done"),
        );
        assert_eq!(bind(&host, &polite, &BTreeMap::new()), Ok(()));
        host.close();
        wait_until("the helper's own cleanup", || dir.path().join("session").exists());

        let stubborn =
            portal_helper(dir.path(), &format!("trap '' TERM\n{bound}\nwhile [ -d \"$PWD\" ]; do sleep 0.05; done"));
        assert_eq!(bind(&host, &stubborn, &BTreeMap::new()), Ok(()));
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
        let flood = portal_helper(
            dir.path(),
            "head -c 8192 /dev/zero | tr '\\0' 'x'\nwhile [ -d \"$PWD\" ]; do sleep 0.05; done",
        );
        let host = LinuxPortalHost::with_platform_override(true, true, Some(flood));
        let err = bind(&host, host.helper_path.as_deref().expect("helper"), &BTreeMap::new());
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
            "printf '%s ' \"$@\" > args\nwhile [ ! -e go ] && [ -d \"$PWD\" ]; do sleep 0.02; done\necho '{\"type\":\"bound\",\"triggerDescription\":\"Super+D\"}'\nread -r _",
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
        let stalled = portal_helper(dir.path(), "while [ -d \"$PWD\" ]; do sleep 0.05; done");
        let host2 = Arc::new(LinuxPortalHost::with_platform_override(true, true, Some(stalled)));
        let (done2_tx, done2_rx) = channel();
        host2.start_bind_async_with(None, BTreeMap::new(), 60_000, move |res| {
            done2_tx.send(res).ok();
        });
        // Give the background thread a moment to enter begin_bind, then close.
        wait(Duration::from_millis(80));
        host2.close();
        let cancelled = done2_rx.recv_timeout(Duration::from_secs(2)).expect("close cancels pending bind promptly");
        assert!(cancelled.is_err());
        assert!(!host2.active());

        // Closing before the background thread got to run: the desktop is never asked.
        let ran = dir.path().join("ran");
        let eager = portal_helper(dir.path(), "touch ran\nread -r _");
        let host3 = Arc::new(LinuxPortalHost::with_platform_override(true, true, Some(eager)));
        let (done3_tx, done3_rx) = channel();
        let closing = Arc::clone(&host3);
        host3.start_bind_async_with_spawner(
            None,
            BTreeMap::new(),
            5_000,
            move |res| {
                done3_tx.send(res).ok();
            },
            move |task| {
                closing.close();
                task();
                Ok(())
            },
        );
        assert_eq!(done3_rx.try_recv(), Ok(Err("Desktop shortcut setup was cancelled.".to_owned())));
        assert!(!ran.exists());
    }

    /// The app may be idle behind other windows when the chord is pressed: the desktop's report has
    /// to wake it, with the time it arrived.
    #[cfg(unix)]
    #[test]
    fn a_press_wakes_the_app_and_keeps_the_time_it_arrived() {
        let dir = tempfile::tempdir().expect("temp dir");
        let helper = portal_helper(
            dir.path(),
            "echo '{\"type\":\"bound\",\"triggerDescription\":\"\"}'\n\
             while [ ! -e press ] && [ -d \"$PWD\" ]; do sleep 0.02; done\necho '{\"type\":\"activated\"}'\nread -r _",
        );
        let host = LinuxPortalHost::with_platform_override(true, true, None);
        let clock = Arc::new(aiden_core::FakeClock::new(1_000));
        let (woken, wakes) = channel();
        host.listen(clock.clone(), move || {
            woken.send(()).ok();
        });
        assert_eq!(bind(&host, &helper, &BTreeMap::new()), Ok(()));
        clock.advance(500);
        std::fs::write(dir.path().join("press"), "").expect("press the chord");
        wakes.recv_timeout(Duration::from_secs(5)).expect("the press wakes the app");
        clock.advance(500);
        assert_eq!(host.drain_events(), [(PortalEvent::Activated, 1_500)]);
        host.close();
    }

    /// Stands in for Aiden's own clipboard; `false` refuses every write.
    #[derive(Clone)]
    struct FakeClipboard(bool, Arc<Mutex<String>>);

    impl AppClipboard for FakeClipboard {
        fn read(&self, kind: ClipboardKind) -> Option<String> {
            (kind == ClipboardKind::Clipboard).then(|| lock(&self.1).clone())
        }
        fn write(&mut self, text: &str) -> bool {
            if self.0 {
                text.clone_into(&mut lock(&self.1));
            }
            self.0
        }
    }

    /// A paster whose PATH holds only `tools` (name and script body, run in the PATH folder), with
    /// "old text" on Aiden's clipboard.
    #[cfg(unix)]
    fn paster(
        bin: &std::path::Path,
        session: &[(&str, &str)],
        tools: &[(&str, &str)],
        writable: bool,
    ) -> (SharedLinuxPaster, Arc<Mutex<String>>) {
        use std::os::unix::fs::PermissionsExt as _;
        for (name, body) in tools {
            let tool = bin.join(name);
            let script = format!("#!/bin/sh\nPATH=/usr/bin:/bin\ncd '{}'\n{body}\n", bin.display());
            std::fs::write(&tool, script).expect("write the tool");
            std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).expect("make it executable");
        }
        let mut env = BTreeMap::from([("PATH".to_owned(), bin.display().to_string())]);
        env.extend(session.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())));
        let clipboard = Arc::new(Mutex::new("old text".to_owned()));
        let clock: Arc<dyn Clock> = Arc::new(aiden_core::FakeClock::new(10_000));
        let own = Box::new(FakeClipboard(writable, Arc::clone(&clipboard)));
        (SharedLinuxPaster::with_deps(LiveLinuxPasteDeps::with_env(clock, env, own)), clipboard)
    }

    const X11: &[(&str, &str)] = &[("XDG_SESSION_TYPE", "x11"), ("DISPLAY", ":0")];
    const SWAY: &[(&str, &str)] =
        &[("XDG_SESSION_TYPE", "wayland"), ("WAYLAND_DISPLAY", "wayland-0"), ("XDG_CURRENT_DESKTOP", "sway")];

    #[cfg(unix)]
    #[test]
    fn live_linux_paste_deps_runs_injected_wayland_tools_without_shell() {
        let dir = tempfile::tempdir().expect("temp dir");
        let (paster, clipboard) = paster(dir.path(), SWAY, &[("wtype", "cat > typed.txt")], true);
        assert_eq!(paster.status().tool, Some(aiden_voice::paste_linux::LinuxPasteTool::Wtype));
        let delivery = paster.deliver("hello $(uname)", DictationLinuxPasteMethod::Type).expect("typed");
        assert_eq!(delivery.outcome, aiden_voice::paste::PasteOutcome::Pasted);
        assert_eq!(std::fs::read_to_string(dir.path().join("typed.txt")).expect("typed output"), "hello $(uname)");
        assert_eq!(*lock(&clipboard), "old text", "typing leaves the clipboard alone");
    }

    /// Main writes through Electron's own clipboard (`dictation-paste-linux.ts:131-139`), so no
    /// clipboard tool has to be installed.
    #[cfg(unix)]
    #[test]
    fn without_a_clipboard_tool_the_transcript_goes_on_aidens_own_clipboard() {
        use aiden_voice::paste::PasteOutcome::{Copied, Pasted};
        let dir = tempfile::tempdir().expect("temp dir");
        let (with_keys, clipboard) = paster(dir.path(), X11, &[("xdotool", "echo \"$@\" > keys")], true);
        let delivery = with_keys.deliver("the transcript", DictationLinuxPasteMethod::Auto).expect("pasted");
        assert_eq!(delivery.outcome, Pasted);
        assert_eq!(*lock(&clipboard), "the transcript", "the keys paste the transcript");
        assert!(dir.path().join("keys").exists());
        wait_until("the previous clipboard", || *lock(&clipboard) == "old text");

        let empty = tempfile::tempdir().expect("temp dir");
        for (method, says) in [
            (DictationLinuxPasteMethod::Auto, "Copied — install xdotool to paste automatically."),
            (DictationLinuxPasteMethod::Copy, "Copied — press Ctrl+V to paste."),
        ] {
            let (bare, clipboard) = paster(empty.path(), X11, &[], true);
            let delivery = bare.deliver("the transcript", method).expect("copied");
            assert_eq!((delivery.outcome, delivery.message.as_deref()), (Copied, Some(says)));
            assert_eq!(*lock(&clipboard), "the transcript");
        }
    }

    /// The old clipboard may be a password: no keys are sent for a transcript nothing took.
    #[cfg(unix)]
    #[test]
    fn a_transcript_no_clipboard_takes_is_reported_and_no_keys_are_sent() {
        let dir = tempfile::tempdir().expect("temp dir");
        let tools = [("xdotool", "touch keys"), ("xclip", "cat > /dev/null; exit 1")];
        let (paster, clipboard) = paster(dir.path(), X11, &tools, false);
        for method in [DictationLinuxPasteMethod::Auto, DictationLinuxPasteMethod::Copy] {
            let failed = paster.deliver("the transcript", method);
            assert_eq!(failed, Err(aiden_voice::paste_linux::CLIPBOARD_UNAVAILABLE_MESSAGE.to_owned()));
        }
        assert!(!dir.path().join("keys").exists());
        assert_eq!(*lock(&clipboard), "old text");
    }

    /// `xclip -i` answers once it owns the selection; only then may the keys be sent.
    #[cfg(unix)]
    #[test]
    fn the_paste_keys_wait_for_a_slow_clipboard_tool() {
        let dir = tempfile::tempdir().expect("temp dir");
        let xclip =
            "case \"$*\" in *-o) cat held 2>/dev/null;; *) text=$(cat); sleep 0.3; printf %s \"$text\" > held;; esac";
        let (paster, _) = paster(dir.path(), X11, &[("xdotool", "cp held pasted"), ("xclip", xclip)], false);
        let delivery = paster.deliver("the transcript", DictationLinuxPasteMethod::Auto).expect("pasted");
        assert_eq!(delivery.outcome, aiden_voice::paste::PasteOutcome::Pasted);
        assert_eq!(std::fs::read_to_string(dir.path().join("pasted")).expect("pasted"), "the transcript");
    }

    #[cfg(unix)]
    #[test]
    fn a_long_clipboard_comes_back_whole_after_a_paste() {
        let dir = tempfile::tempdir().expect("temp dir");
        let held = dir.path().join("held");
        let long = "long clipboard ".repeat(4 * OUTPUT_LIMIT / 15);
        std::fs::write(&held, &long).expect("fill the clipboard");
        let xclip = "case \"$*\" in *-o) cat held;; *) cat > next; mv next held;; esac";
        let (paster, _) = paster(dir.path(), X11, &[("xdotool", "true"), ("xclip", xclip)], false);
        paster.deliver("the transcript", DictationLinuxPasteMethod::Auto).expect("pasted");
        wait_until("the previous clipboard", || std::fs::read_to_string(&held).is_ok_and(|text| text == long));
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
