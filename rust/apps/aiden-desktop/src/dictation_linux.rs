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
use aiden_voice::paste_linux::{ClipboardKind, LinuxPasteDeps, LinuxPaster, LinuxRunOptions, LinuxRunResult};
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
}

impl LiveLinuxPasteDeps {
    #[must_use]
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self { clock }
    }

    fn which(&self, name: &str) -> Option<String> {
        let env = self.env();
        aiden_voice::paste_linux::find_executables(env.get("PATH").map(String::as_str), &[name], is_executable_file)
            .remove(name)
    }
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

    fn write_clipboard(&mut self, text: &str, kind: ClipboardKind) {
        let env = self.env();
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
            use std::os::unix::fs::MetadataExt;
            // `process.getuid()`: a process owns its own `/proc/self`.
            std::fs::metadata("/proc/self").map(|m| m.uid()).unwrap_or(u32::MAX)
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
        Self(Arc::new(Mutex::new(LinuxPaster::new(LiveLinuxPasteDeps::new(clock)))))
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

/// The helper launch TS uses (`spawn(helper, ["bind"], { env: linuxDesktopBusEnvironment() })`):
/// the explicit `bind` verb, and only the local desktop bus out of `environment`.
fn portal_helper_command(helper: &std::path::Path, environment: &BTreeMap<String, String>) -> Command {
    let mut command = Command::new(helper);
    command
        .arg("bind")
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
}

impl LinuxPortalHost {
    /// Create a portal supervisor for this host; probes desktop metadata on Linux only.
    #[must_use]
    pub fn new(home: Option<&str>, helper_path: Option<std::path::PathBuf>) -> Self {
        let desktop_entry_available = cfg!(target_os = "linux")
            && aiden_voice::portal::linux_dictation_desktop_entry_available(home, |path| {
                std::path::Path::new(path).exists()
            });
        Self {
            portal: Arc::new(Mutex::new(aiden_voice::portal::LinuxDictationPortal::new())),
            helper_path,
            desktop_entry_available,
        }
    }

    /// Whether desktop metadata for the GlobalShortcuts portal is discoverable on this host.
    #[must_use]
    pub const fn desktop_entry_available(&self) -> bool {
        self.desktop_entry_available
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

    /// Start binding the portal helper on Linux.
    ///
    /// # Errors
    /// Returns an error if the helper cannot be spawned or the portal does not bind.
    #[allow(clippy::disallowed_methods, reason = "process.env: the helper needs the session's desktop bus address")]
    pub fn bind_sync(&self) -> Result<(), String> {
        if !cfg!(target_os = "linux") {
            return Ok(());
        }
        if !self.desktop_entry_available {
            return Err("Install the Aiden Agent desktop entry to use Linux hold-to-talk shortcuts.".into());
        }
        let Some(helper) = &self.helper_path else {
            return Err("Linux GlobalShortcuts portal helper is unavailable.".into());
        };
        self.bind_helper(helper, &std::env::vars().collect())
    }

    /// Start `helper` and wait for its first answer.
    fn bind_helper(&self, helper: &std::path::Path, environment: &BTreeMap<String, String>) -> Result<(), String> {
        let mut child = portal_helper_command(helper, environment)
            .spawn()
            .map_err(|e| format!("Could not start Linux portal helper: {e}"))?;
        let stdout = child.stdout.take();
        let generation = {
            let mut portal = self.portal.lock().unwrap_or_else(PoisonError::into_inner);
            portal.begin_bind(|| Ok(SystemPortalChild { child: Some(child) }))
        };
        if let Some(stdout) = stdout {
            let portal = Arc::clone(&self.portal);
            std::thread::spawn(move || {
                use std::io::BufRead;
                let mut reader = std::io::BufReader::new(stdout);
                let mut line = String::new();
                while let Ok(n) = reader.read_line(&mut line) {
                    if n == 0 {
                        break;
                    }
                    portal.lock().unwrap_or_else(PoisonError::into_inner).feed_stdout(generation, &line);
                    line.clear();
                }
                portal.lock().unwrap_or_else(PoisonError::into_inner).on_exit(generation);
            });
        }
        let (_keep, tick) = channel::<()>();
        for _ in 0..100 {
            let outcome = self.portal.lock().unwrap_or_else(PoisonError::into_inner).bind_outcome().clone();
            match outcome {
                aiden_voice::portal::BindOutcome::Bound { .. } => return Ok(()),
                aiden_voice::portal::BindOutcome::Failed(err) => return Err(err),
                aiden_voice::portal::BindOutcome::Pending => {
                    // Nothing is ever sent: the timeout is the 50 ms poll interval.
                    tick.recv_timeout(Duration::from_millis(50)).ok();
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
        let script =
            format!("#!/bin/sh\n[ \"$#\" = 1 ] && [ \"$1\" = bind ] || exit 6\ncd '{}'\n{body}\n", dir.display());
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
        let host = LinuxPortalHost::new(None, None);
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
        let host = LinuxPortalHost::new(None, None);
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
        let host = LinuxPortalHost::new(None, None);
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
}
