//! One shell the PTY helper runs: its PTY, its screen, and its recent output.

use std::collections::VecDeque;
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::ExitStatusExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use aiden_core::Clock;
use rustix::event::{PollFd, PollFlags, poll};
use rustix::fs::{Mode, OFlags};
use rustix::io::Errno;
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions};
use rustix::pty::OpenptFlags;
use rustix::termios::Winsize;

use super::protocol::{CreatePty, Lifecycle, ProcessInfo, PtyDetails, Role};
use crate::vt::VtScreen;

/// Raw output kept for a window that attaches or falls behind.
const RING_BYTES: usize = 1024 * 1024;
/// Output the controller may still owe before the shell is made to wait, as a terminal does.
const MAX_CONTROLLER_LAG: u64 = RING_BYTES as u64 / 2;
const READ_BYTES: usize = 64 * 1024;
/// Input frames that may wait for a program that is not reading.
const MAX_QUEUED_INPUTS: usize = 256;
/// How long output may still arrive after the shell exits, from jobs that hold its terminal.
const DRAIN: Duration = Duration::from_millis(250);

/// The last [`RING_BYTES`] of output, addressed by their offset since the shell started.
#[derive(Debug, Default)]
struct OutputRing {
    start: u64,
    bytes: VecDeque<u8>,
}

impl OutputRing {
    fn end(&self) -> u64 {
        self.start + self.bytes.len() as u64
    }

    fn push(&mut self, bytes: &[u8]) {
        let bytes_kept = bytes.get(bytes.len().saturating_sub(RING_BYTES)..).unwrap_or_default();
        let over = (self.bytes.len() + bytes_kept.len()).saturating_sub(RING_BYTES);
        self.bytes.drain(..over);
        self.bytes.extend(bytes_kept);
        self.start += (over + bytes.len() - bytes_kept.len()) as u64;
    }

    /// At most `limit` bytes from `offset`, which must not be before [`Self::start`].
    fn read(&self, offset: u64, limit: usize) -> Vec<u8> {
        let from = usize::try_from(offset.saturating_sub(self.start)).unwrap_or(usize::MAX).min(self.bytes.len());
        self.bytes.range(from..).take(limit).copied().collect()
    }
}

#[derive(Debug)]
struct Controller {
    attachment_id: String,
    /// Output handed to it so far.
    sent: u64,
}

struct State {
    screen: VtScreen,
    ring: OutputRing,
    lifecycle: Lifecycle,
    exited_at: Option<i64>,
    /// The kernel has not given the shell's pid back yet, so signalling it is safe.
    signalable: bool,
    /// The reader is holding output back for a window that is behind.
    held_back: bool,
    /// No more output will come.
    drained: bool,
    controller: Option<Controller>,
    /// Counts controller changes.
    generation: u64,
    /// Counts resizes; with who made the last one, so it is not told about its own.
    resizes: u64,
    resized_by: Option<String>,
    size: (u16, u16),
}

/// A shell on its own PTY.
pub struct Shell {
    pub id: u64,
    pub group_id: String,
    pub pid: Pid,
    title: String,
    command: Vec<String>,
    cwd: String,
    started_at: i64,
    master: Arc<OwnedFd>,
    input: SyncSender<Vec<u8>>,
    state: Mutex<State>,
    changed: Condvar,
    /// Ends the reader when closed over.
    stop_reading: UnixStream,
    clock: Arc<dyn Clock>,
}

/// Where a new subscription starts.
#[derive(Debug)]
pub struct Attached {
    pub role: Role,
    pub generation: u64,
    pub requested: u64,
    pub available: u64,
    pub end: u64,
    pub replay: Vec<u8>,
    /// The screen after `replay`, if it was asked for.
    pub checkpoint: Option<Vec<u8>>,
    pub process: ProcessInfo,
}

/// What a subscription sends next.
#[derive(Debug, PartialEq, Eq)]
pub enum Next {
    Output {
        start: u64,
        data: Vec<u8>,
    },
    Resized {
        cols: u16,
        rows: u16,
        generation: u64,
        checkpoint: Vec<u8>,
    },
    ControllerChanged {
        attachment_id: Option<String>,
        generation: u64,
    },
    Exited {
        exit_code: Option<i32>,
        signal: Option<String>,
        final_offset: u64,
    },
    /// It fell so far behind that output was lost. It attaches again from a checkpoint.
    Lost,
    Detached,
}

/// How far one subscription has got.
#[derive(Debug)]
pub struct Subscription {
    pub attachment_id: String,
    sent: u64,
    generation: u64,
    resizes: u64,
    detached: bool,
}

fn open_pty(cols: u16, rows: u16) -> io::Result<(OwnedFd, OwnedFd)> {
    let flags = OpenptFlags::RDWR | OpenptFlags::NOCTTY;
    #[cfg(target_os = "linux")]
    let flags = flags | OpenptFlags::CLOEXEC;
    let master = rustix::pty::openpt(flags)?;
    // macOS cannot open it close-on-exec. The caller holds the spawn lock, so no child can start
    // in between.
    rustix::io::fcntl_setfd(&master, rustix::io::FdFlags::CLOEXEC)?;
    rustix::pty::grantpt(&master)?;
    rustix::pty::unlockpt(&master)?;
    let name = rustix::pty::ptsname(&master, Vec::new())?;
    let slave = rustix::fs::open(name.as_c_str(), OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC, Mode::empty())?;
    rustix::termios::tcsetwinsize(&slave, winsize(cols, rows))?;
    Ok((master, slave))
}

fn winsize(cols: u16, rows: u16) -> Winsize {
    Winsize { ws_col: cols, ws_row: rows, ws_xpixel: 0, ws_ypixel: 0 }
}

/// The name of signal `number`, as Node reports it.
fn signal_name(number: i32) -> String {
    let name = match number {
        1 => "SIGHUP",
        2 => "SIGINT",
        3 => "SIGQUIT",
        6 => "SIGABRT",
        9 => "SIGKILL",
        11 => "SIGSEGV",
        13 => "SIGPIPE",
        15 => "SIGTERM",
        _ => return format!("signal {number}"),
    };
    name.to_owned()
}

impl Shell {
    /// Starts `request.program` on a new PTY. `launcher` is this program: run as `launcher exec`,
    /// it makes the PTY its controlling terminal and becomes the shell.
    pub fn start(
        id: u64,
        request: CreatePty,
        seed: &[u8],
        launcher: &Path,
        clock: Arc<dyn Clock>,
    ) -> io::Result<Arc<Self>> {
        let CreatePty { program, args, cwd, env, group_id, title, cols, rows, seed_base64: _ } = request;
        let mut screen = VtScreen::new(cols, rows);
        if !seed.is_empty() {
            screen.write_bytes(seed, clock.now_ms());
            drop(screen.take_responses());
        }
        let size = (screen.cols(), screen.rows());
        let (master, child) = aiden_core::spawn_lock::with_spawn_lock(|| -> io::Result<(OwnedFd, Child)> {
            let (master, slave) = open_pty(size.0, size.1)?;
            let child = Command::new(launcher)
                .args(["exec", "--", &program])
                .args(&args)
                .env_clear()
                .envs(&env)
                .current_dir(&cwd)
                .stdin(Stdio::from(slave.try_clone()?))
                .stdout(Stdio::from(slave.try_clone()?))
                .stderr(Stdio::from(slave))
                .spawn()?;
            Ok((master, child))
        })?;
        let pid = Pid::from_child(&child);
        let (input, inputs) = sync_channel(MAX_QUEUED_INPUTS);
        let (stop_reading, stopped) = aiden_core::spawn_lock::with_spawn_lock(UnixStream::pair)?;
        let mut command = vec![program];
        command.extend(args);
        let shell = Arc::new(Self {
            id,
            group_id,
            pid,
            title,
            command,
            cwd,
            started_at: clock.now_ms(),
            master: Arc::new(master),
            input,
            state: Mutex::new(State {
                screen,
                ring: OutputRing::default(),
                lifecycle: Lifecycle::Running,
                exited_at: None,
                signalable: true,
                held_back: false,
                drained: false,
                controller: None,
                generation: 0,
                resizes: 0,
                resized_by: None,
                size,
            }),
            changed: Condvar::new(),
            stop_reading,
            clock,
        });
        let spawn = |name: &str, run: Box<dyn FnOnce() + Send>| {
            std::thread::Builder::new().name(name.to_owned()).spawn(run).map(drop)
        };
        let master = Arc::clone(&shell.master);
        let started = spawn("aiden-pty-input", Box::new(move || write_inputs(&master, &inputs)))
            .and_then(|()| {
                let reader = Arc::clone(&shell);
                spawn("aiden-pty-output", Box::new(move || reader.read_output(&stopped)))
            })
            .and_then(|()| {
                let waiter = Arc::clone(&shell);
                spawn("aiden-pty-wait", Box::new(move || waiter.wait(child)))
            });
        if let Err(error) = started {
            shell.signal(Signal::KILL);
            return Err(error);
        }
        Ok(shell)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn read_output(&self, stopped: &UnixStream) {
        let mut buffer = vec![0; READ_BYTES];
        loop {
            let mut fds = [PollFd::new(&*self.master, PollFlags::IN), PollFd::new(stopped, PollFlags::IN)];
            match poll(&mut fds, None) {
                Ok(_) => {}
                Err(Errno::INTR) => continue,
                Err(_) => break,
            }
            let [output, stop] = fds.map(|fd| !fd.revents().is_empty());
            if output {
                match rustix::io::read(&*self.master, &mut buffer) {
                    // Linux reports the last close as `EIO`, macOS as an end of file.
                    Ok(0) => break,
                    Ok(count) => self.accept_output(buffer.get(..count).unwrap_or_default()),
                    Err(Errno::INTR | Errno::AGAIN) => {}
                    Err(_) => break,
                }
            } else if stop {
                break;
            }
        }
        self.state().drained = true;
        self.changed.notify_all();
    }

    fn accept_output(&self, bytes: &[u8]) {
        let mut state = self.state();
        // A window that cannot keep up slows the program down rather than losing its output.
        while state.controller.as_ref().is_some_and(|c| state.ring.end().saturating_sub(c.sent) > MAX_CONTROLLER_LAG) {
            state.held_back = true;
            state = self.changed.wait(state).unwrap_or_else(PoisonError::into_inner);
        }
        state.held_back = false;
        state.screen.write_bytes(bytes, self.clock.now_ms());
        state.ring.push(bytes);
        let answers = state.screen.take_responses();
        // The window answers a program's questions while one controls the shell; with nobody
        // attached the helper does, so a program waiting for an answer is not stuck.
        let unattended = state.controller.is_none();
        drop(state);
        self.changed.notify_all();
        if unattended && !answers.is_empty() {
            drop(self.input.try_send(answers));
        }
    }

    fn wait(&self, mut child: Child) {
        // Learn of the exit before the pid is given back, so no signal can reach a stranger.
        let exited = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT;
        while let Err(Errno::INTR) = rustix::process::waitid(WaitId::Pid(self.pid), exited) {}
        self.state().signalable = false;
        let status = child.wait();
        let mut state = self.state();
        loop {
            let (next, waited) = self
                .changed
                .wait_timeout_while(state, DRAIN, |state| !state.drained)
                .unwrap_or_else(PoisonError::into_inner);
            state = next;
            // Output held back for a slow window is still coming, however long that takes.
            if !waited.timed_out() || !state.held_back {
                break;
            }
        }
        let drained = state.drained;
        drop(state);
        if !drained {
            // A job left in the background still holds the terminal. The shell is over.
            drop(self.stop_reading.shutdown(std::net::Shutdown::Both));
        }
        let mut state = self.state();
        state.lifecycle = lifecycle_of(status);
        state.exited_at = Some(self.clock.now_ms());
        state.drained = true;
        drop(state);
        self.changed.notify_all();
    }

    pub fn is_running(&self) -> bool {
        matches!(self.state().lifecycle, Lifecycle::Running)
    }

    /// Waits up to `limit` for the shell to end. Returns whether it did.
    pub fn wait_exited(&self, limit: Duration) -> bool {
        let (state, _) = self
            .changed
            .wait_timeout_while(self.state(), limit, |state| matches!(state.lifecycle, Lifecycle::Running))
            .unwrap_or_else(PoisonError::into_inner);
        !matches!(state.lifecycle, Lifecycle::Running)
    }

    /// Signals the shell's process group. Jobs it detached keep their normal Unix semantics.
    pub fn signal(&self, signal: Signal) {
        // Until `launcher exec` has made its session there is no group, only the process.
        if self.state().signalable && rustix::process::kill_process_group(self.pid, signal).is_err() {
            rustix::process::kill_process(self.pid, signal).ok();
        }
    }

    pub fn info(&self) -> ProcessInfo {
        self.info_of(&self.state(), None)
    }

    /// [`Self::info`] with the program in the foreground, which takes a process lookup.
    pub fn info_with_foreground(&self) -> ProcessInfo {
        let foreground = self.is_running().then(|| self.foreground()).flatten();
        self.info_of(&self.state(), foreground)
    }

    fn info_of(&self, state: &State, foreground_process: Option<String>) -> ProcessInfo {
        ProcessInfo {
            id: self.id,
            mode: "pty".to_owned(),
            pid: u32::try_from(self.pid.as_raw_pid()).ok(),
            command: self.command.clone(),
            cwd: self.cwd.clone(),
            group_id: self.group_id.clone(),
            lifecycle: state.lifecycle.clone(),
            output_head: state.ring.start,
            output_tail: state.ring.end(),
            started_at: self.started_at,
            exited_at: state.exited_at,
            pty: Some(PtyDetails {
                title: self.title.clone(),
                user_title: None,
                foreground_process,
                cols: state.size.0,
                rows: state.size.1,
            }),
        }
    }

    fn foreground(&self) -> Option<String> {
        let group = rustix::termios::tcgetpgrp(&*self.master).ok().filter(|group| *group != self.pid)?;
        let mut command = Command::new("/bin/ps");
        command.args(["-o", "comm=", "-p", &group.as_raw_pid().to_string()]).stdin(Stdio::null()).stderr(Stdio::null());
        let output = aiden_core::spawn_lock::spawn(command.stdout(Stdio::piped())).and_then(Child::wait_with_output);
        let name = String::from_utf8_lossy(&output.ok()?.stdout).trim().to_owned();
        let name = PathBuf::from(name).file_name()?.to_string_lossy().into_owned();
        Some(name).filter(|name| !name.is_empty())
    }

    /// The screen as terminal bytes, its text, its cursor, and the shell they belong to.
    /// `checkpoint` turns a screen into bytes that fit a frame.
    pub fn snapshot<T>(&self, checkpoint: impl FnOnce(&VtScreen) -> T) -> (ProcessInfo, T) {
        let state = self.state();
        (self.info_of(&state, None), checkpoint(&state.screen))
    }

    /// Queues `bytes` for the shell. Only the controller types.
    pub fn type_input(&self, attachment_id: &str, cols: u16, rows: u16, bytes: Vec<u8>) -> Result<(), String> {
        self.resize(Some(attachment_id), cols, rows)?;
        if bytes.is_empty() {
            return Ok(());
        }
        self.input.try_send(bytes).map_err(|_| "the program is not reading its input".to_owned())
    }

    /// Fits the screen and the PTY. The new size reaches the program as `SIGWINCH`.
    pub fn resize(&self, attachment_id: Option<&str>, cols: u16, rows: u16) -> Result<(), String> {
        let mut state = self.state();
        if !matches!(state.lifecycle, Lifecycle::Running) {
            return Err("the shell has exited".to_owned());
        }
        if attachment_id.is_none() || state.controller.as_ref().map(|c| c.attachment_id.as_str()) != attachment_id {
            return Err("another window controls this terminal".to_owned());
        }
        state.screen.resize(cols, rows);
        let size = (state.screen.cols(), state.screen.rows());
        if size == state.size {
            return Ok(());
        }
        state.size = size;
        state.resizes += 1;
        state.resized_by = attachment_id.map(str::to_owned);
        let resized = rustix::termios::tcsetwinsize(&*self.master, winsize(size.0, size.1));
        drop(state);
        self.changed.notify_all();
        resized.map_err(|error| io::Error::from(error).to_string())
    }

    /// Adds a subscription that has read up to `offset`. A second controller only observes unless
    /// it takes over. All of the answer, the screen's `checkpoint` too, is of the same moment.
    pub fn attach(
        &self,
        attachment_id: &str,
        offset: u64,
        role: Role,
        takeover: bool,
        checkpoint: bool,
    ) -> (Attached, Subscription) {
        let mut state = self.state();
        let end = state.ring.end();
        let free = state.controller.as_ref().is_none_or(|c| c.attachment_id == attachment_id);
        let role = if role == Role::Controller && (free || takeover) { Role::Controller } else { Role::Observer };
        if role == Role::Controller {
            state.controller = Some(Controller { attachment_id: attachment_id.to_owned(), sent: end });
            state.generation += 1;
        }
        let available = offset.clamp(state.ring.start, end);
        let attached = Attached {
            role,
            generation: state.generation,
            requested: offset,
            available,
            end,
            replay: state.ring.read(available, usize::MAX),
            checkpoint: checkpoint.then(|| super::daemon::fit_checkpoint(&state.screen)),
            process: self.info_of(&state, None),
        };
        let subscription = Subscription {
            attachment_id: attachment_id.to_owned(),
            sent: end,
            generation: state.generation,
            resizes: state.resizes,
            detached: false,
        };
        drop(state);
        self.changed.notify_all();
        (attached, subscription)
    }

    /// Waits for what `subscription` sends next. Calling it again says the last one was sent.
    pub fn next(&self, subscription: &Mutex<Subscription>, limit: usize) -> Next {
        let mut state = self.state();
        loop {
            // Always the shell's lock before the subscription's.
            let mut sub = subscription.lock().unwrap_or_else(PoisonError::into_inner);
            if sub.detached {
                return Next::Detached;
            }
            let end = state.ring.end();
            let sent = sub.sent;
            if let Some(controller) = state.controller.as_mut().filter(|c| c.attachment_id == sub.attachment_id)
                && controller.sent != sent
            {
                controller.sent = sent;
                self.changed.notify_all();
            }
            if sent < state.ring.start {
                return Next::Lost;
            }
            if sent < end {
                let data = state.ring.read(sent, limit);
                sub.sent += data.len() as u64;
                return Next::Output { start: sent, data };
            }
            if sub.resizes != state.resizes {
                sub.resizes = state.resizes;
                if state.resized_by.as_deref() != Some(&sub.attachment_id) {
                    return Next::Resized {
                        cols: state.size.0,
                        rows: state.size.1,
                        generation: state.generation,
                        checkpoint: super::daemon::fit_checkpoint(&state.screen),
                    };
                }
            }
            if sub.generation != state.generation {
                sub.generation = state.generation;
                return Next::ControllerChanged {
                    attachment_id: state.controller.as_ref().map(|c| c.attachment_id.clone()),
                    generation: state.generation,
                };
            }
            if state.drained
                && let Lifecycle::Exited { exit_code, signal } = &state.lifecycle
            {
                return Next::Exited { exit_code: *exit_code, signal: signal.clone(), final_offset: end };
            }
            drop(sub);
            state = self.changed.wait(state).unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Ends `subscription`. The shell keeps running, and needs no controller to do so.
    pub fn detach(&self, subscription: &Mutex<Subscription>) {
        let mut state = self.state();
        let mut sub = subscription.lock().unwrap_or_else(PoisonError::into_inner);
        if std::mem::replace(&mut sub.detached, true) {
            return;
        }
        // A window that attached again under the same name has a newer generation.
        if state.controller.as_ref().is_some_and(|c| c.attachment_id == sub.attachment_id)
            && state.generation == sub.generation
        {
            state.controller = None;
            state.generation += 1;
        }
        drop(sub);
        drop(state);
        self.changed.notify_all();
    }
}

fn lifecycle_of(status: io::Result<ExitStatus>) -> Lifecycle {
    match status {
        Ok(status) => Lifecycle::Exited { exit_code: status.code(), signal: status.signal().map(signal_name) },
        Err(_) => Lifecycle::Exited { exit_code: None, signal: None },
    }
}

/// Writes queued input until the shell is gone. A program that does not read blocks only this.
fn write_inputs(master: &OwnedFd, inputs: &Receiver<Vec<u8>>) {
    for input in inputs {
        let mut rest = input.as_slice();
        while !rest.is_empty() {
            match rustix::io::write(master, rest) {
                Ok(count) => rest = rest.get(count..).unwrap_or_default(),
                Err(Errno::INTR) => {}
                Err(_) => break,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ring_keeps_the_newest_output_at_its_own_offsets() {
        let mut ring = OutputRing::default();
        ring.push(b"hello");
        assert_eq!((ring.start, ring.end()), (0, 5));
        assert_eq!(ring.read(2, 2), b"ll");
        ring.push(&vec![b'x'; RING_BYTES - 3]);
        assert_eq!((ring.start, ring.end()), (2, RING_BYTES as u64 + 2));
        assert_eq!(ring.read(2, 4), b"llox");
        // One write larger than the ring.
        ring.push(&[vec![b'y'; RING_BYTES], b"end".to_vec()].concat());
        assert_eq!(ring.end() - ring.start, RING_BYTES as u64);
        assert_eq!(ring.end(), 2 * RING_BYTES as u64 + 5);
        assert_eq!(ring.read(ring.end() - 3, 10), b"end");
        assert_eq!(ring.read(ring.end(), 10), b"");
    }
}
