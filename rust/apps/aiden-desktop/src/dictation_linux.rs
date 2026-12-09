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

/// Helper process handle for [`aiden_voice::portal::LinuxDictationPortal`].
pub struct SystemPortalChild {
    child: std::process::Child,
    exited: bool,
}

impl aiden_voice::portal::PortalChild for SystemPortalChild {
    fn kill(&mut self, signal: aiden_voice::portal::PortalKillSignal) {
        if self.exited {
            return;
        }
        match signal {
            aiden_voice::portal::PortalKillSignal::Default | aiden_voice::portal::PortalKillSignal::SigKill => {
                drop(self.child.kill());
                if self.child.try_wait().ok().flatten().is_some() {
                    self.exited = true;
                }
            }
        }
    }

    fn has_exited(&self) -> bool {
        self.exited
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
        let mut child = Command::new(helper)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Could not start Linux portal helper: {e}"))?;
        let stdout = child.stdout.take();
        let generation = {
            let mut portal = self.portal.lock().unwrap_or_else(PoisonError::into_inner);
            portal.begin_bind(|| Ok(SystemPortalChild { child, exited: false }))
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
}
