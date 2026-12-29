//! The app's side of the PTY helper (`main/services/opencode-pty-daemon.ts`): start one, claim
//! it, hand it to the next app across a restart, and never leave one behind.
//!
//! Every call blocks on the helper, so none is made on the UI thread.

use std::collections::HashSet;
use std::fs;
use std::io::{self, ErrorKind};
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use aiden_core::{Clock, IdSource, RandomIds};
use rustix::process::{Pid, Signal};
use serde::{Deserialize, Serialize};

use super::daemon::REGISTRATION_FILE;
use super::private::{Kind, assert_private, ensure_private_directory, is_contained_directory, write_private};
use super::protocol::{
    AUTHENTICATION_FAILED, CreatePty, Envelope, HANDOFF_TTL_MS, Lifecycle, ProcessInfo, Registration, Request,
    Response, Role, decode_base64, incompatibility, read_json, write_json,
};

/// The helper's file name, in `target/<profile>` and in the packaged `Helpers` folder.
pub const HELPER_BINARY: &str = "aiden-pty";
const HANDOFF_FILE: &str = "handoff.json";
const HANDOFF_VERSION: u32 = 1;
/// `OPENCODE_PTY_MACOS_SIGNING_REQUIREMENT`, for Aiden's own helper.
pub const MACOS_SIGNING_REQUIREMENT: &str =
    "anchor apple generic and identifier \"aiden-pty\" and certificate leaf[subject.OU] = \"5WP229CBB8\"";

const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const STARTUP_TIMEOUT: Duration = Duration::from_secs(5);
const REAP_PING_TIMEOUT: Duration = Duration::from_millis(500);
const REAP_SHUTDOWN_TIMEOUT: Duration = Duration::from_millis(1_500);
const REAP_KILL_GRACE: Duration = Duration::from_millis(500);
/// Longer than the helper gives a shell that ignores the hang-up before and after killing it.
const ENDED_TIMEOUT: Duration = Duration::from_millis(2 * crate::pty::KILL_GRACE_MS + 500);
/// `ADOPTION_RETRY_DELAYS_MS`, after a first try at once.
const ADOPTION_RETRY_DELAYS: [Duration; 3] = [Duration::ZERO, Duration::from_millis(100), Duration::from_millis(250)];
/// One try's wait for the last app's helper. Shorter than main's 5 s: the tries go on until the
/// ticket expires, and a terminal opened meanwhile waits for one round of them.
const ADOPTION_PING_TIMEOUT: Duration = Duration::from_secs(1);
/// Between two tries to say where the handed over shells are.
const HANDOFF_WRITE_PAUSE: Duration = Duration::from_millis(100);
/// Between two tries to end a shell whose helper does not answer.
const END_PAUSE: Duration = Duration::from_millis(250);
/// How long a new shell waits for the helper to be started or taken over for another one.
const TURN_PATIENCE: Duration = Duration::from_secs(8);

/// Why the helper could not be used (`OpencodePtyDaemonErrorKind`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HelperError {
    /// The helper program is missing or not one Aiden trusts.
    Binary(String),
    Spawn(String),
    /// Nobody could be reached, so nothing happened. Trying again may work.
    Connect(String),
    /// The request went out and no answer came: the helper may have done it, or may still
    /// (main's `response`).
    Unanswered(String),
    /// Something answered that is not a helper this app understands.
    Protocol(String),
    /// The registration is unsafe, or the helper did not accept its token.
    Registration(String),
    /// The helper refused this request.
    Request(String),
    /// The app is closing.
    Closed,
}

impl std::fmt::Display for HelperError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Binary(message)
            | Self::Spawn(message)
            | Self::Connect(message)
            | Self::Unanswered(message)
            | Self::Protocol(message)
            | Self::Registration(message)
            | Self::Request(message) => f.write_str(message),
            Self::Closed => f.write_str("The terminal helper is closing."),
        }
    }
}

impl std::error::Error for HelperError {}

impl HelperError {
    /// A shell can still run without the helper; it just will not outlive the app. Not after a
    /// request nobody answered: the helper may start that shell too (`isDaemonFallbackError`).
    pub fn allows_fallback(&self) -> bool {
        !matches!(self, Self::Request(_) | Self::Unanswered(_) | Self::Closed)
    }

    /// The helper may only be busy, or gone.
    fn may_pass(&self) -> bool {
        matches!(self, Self::Connect(_) | Self::Unanswered(_))
    }

    fn connect(error: &io::Error) -> Self {
        Self::Connect(format!("The terminal helper could not be reached: {error}"))
    }

    /// Of an exchange on a socket: a timeout or a closed socket may pass, bad bytes will not.
    fn exchange(error: &io::Error) -> Self {
        match error.kind() {
            ErrorKind::InvalidData => Self::Protocol(format!("The terminal helper sent something unreadable: {error}")),
            ErrorKind::WouldBlock | ErrorKind::TimedOut => {
                Self::Unanswered("The terminal helper did not answer in time.".to_owned())
            }
            _ => Self::Unanswered(format!("The terminal helper did not answer: {error}")),
        }
    }

    /// Of a path: missing may pass, unsafe will not.
    fn path(error: &io::Error) -> Self {
        if error.kind() == ErrorKind::PermissionDenied {
            Self::Registration(error.to_string())
        } else {
            Self::Connect(error.to_string())
        }
    }
}

/// How the helper program proves itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trust {
    /// A build of this checkout: a regular executable nobody else can change.
    Development,
    /// A packaged app: on macOS it must also carry Aiden's Developer ID.
    Packaged,
}

#[derive(Clone, Debug)]
pub struct Config {
    /// `<userData>/pty-helper`. Not Electron's `<userData>/pty`: neither app touches the other's.
    pub root: PathBuf,
    pub binary: PathBuf,
    pub trust: Trust,
    /// At most [`HANDOFF_TTL_MS`].
    pub handoff_ttl: Duration,
}

impl Config {
    pub fn new(user_data: &Path, binary: PathBuf, trust: Trust) -> Self {
        let handoff_ttl = Duration::from_millis(HANDOFF_TTL_MS);
        Self { root: user_data.join("pty-helper"), binary, trust, handoff_ttl }
    }
}

/// What the next app needs to know about a shell that the helper cannot tell it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HandedSession {
    pub id: u64,
    /// Output this app has shown and saved. The next one saves what came after.
    pub read_to: u64,
    /// Someone typed in it, so closing it asks first.
    pub typed: bool,
}

/// `<root>/handoff.json` (`DaemonHandoffDescriptor`).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Descriptor {
    version: u32,
    directory: PathBuf,
    instance_id: String,
    ticket: String,
    expires_at: i64,
    #[serde(default)]
    sessions: Vec<HandedSession>,
}

/// What a launch found of the last app's shells.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Adoption {
    /// These shells are this app's now.
    Adopted(Vec<HandedSession>),
    Nothing,
    /// The helper did not answer, and its ticket still holds: another try may adopt it.
    NotYet,
}

/// The helper this app owns.
struct Live {
    directory: PathBuf,
    registration: Registration,
    /// Closing it ends the helper, unless a handoff was asked for.
    owner: Mutex<UnixStream>,
}

/// A helper being stopped, and how much of it is known.
struct Target<'a> {
    directory: &'a Path,
    registration: Option<Registration>,
    pid: Option<u32>,
}

#[derive(Default)]
struct Slot {
    live: Option<Arc<Live>>,
    /// Someone is starting a helper or taking one over ([`Turn`]).
    busy: bool,
    /// Shells taken over for a new terminal, until [`PtyHelper::adopt`] hands them out.
    handed: Option<Vec<HandedSession>>,
    /// The last app's helper did not answer a whole round of tries.
    late: bool,
    closed: bool,
    /// The installed helper does not fit this app. Starting it again would change nothing.
    incompatible: Option<HelperError>,
    verified: bool,
}

/// Which of the helper's shells this app knows of.
#[derive(Default)]
struct Roster {
    /// The workspaces of shells being started, whose ids are not known yet.
    starting: Vec<String>,
    /// Shells that have a session, or that were handed out to be given one. Ids are never reused.
    known: HashSet<u64>,
}

/// The app's one PTY helper, started when the first shell needs it.
pub struct PtyHelper {
    config: Config,
    clock: Arc<dyn Clock>,
    slot: Mutex<Slot>,
    /// Tells of a finished [`Turn`].
    turned: Condvar,
    roster: Mutex<Roster>,
    /// Tells of a shell that started, or did not.
    started: Condvar,
    /// The app is about to go: what is not taken over yet is left to the next one.
    leaving: AtomicBool,
}

/// The right to start a helper or take one over, one thread at a time. Nobody else waits for the
/// helper while it is held.
struct Turn<'a>(&'a PtyHelper);

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        self.0.slot().busy = false;
        self.0.turned.notify_all();
    }
}

/// A shell being started. Until it is dropped the shell may be in the helper without being known.
struct Starting<'a> {
    helper: &'a PtyHelper,
    group_id: String,
}

impl Drop for Starting<'_> {
    fn drop(&mut self) {
        let mut roster = self.helper.roster();
        if let Some(at) = roster.starting.iter().position(|group| *group == self.group_id) {
            roster.starting.swap_remove(at);
        }
        drop(roster);
        self.helper.started.notify_all();
    }
}

impl std::fmt::Debug for PtyHelper {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PtyHelper").field("config", &self.config).finish_non_exhaustive()
    }
}

/// A subscription that has just started.
#[derive(Debug)]
pub struct Attachment {
    pub process: ProcessInfo,
    pub role: Role,
    /// Offset of the first byte of `replay`.
    pub replay_from: u64,
    pub replay: Vec<u8>,
    /// The screen after `replay`, if it was asked for.
    pub checkpoint: Option<Vec<u8>>,
    /// Carries [`super::protocol::StreamFrame`]s from here on.
    pub stream: UnixStream,
}

pub(crate) fn pause(duration: Duration) {
    let clock = aiden_core::SystemClock::new();
    let until = clock.monotonic() + duration;
    while let Some(left) = until.checked_sub(clock.monotonic()).filter(|left| !left.is_zero()) {
        std::thread::park_timeout(left);
    }
}

fn unexpected(response: &Response) -> HelperError {
    HelperError::Protocol(format!("The terminal helper gave an unexpected answer: {response:?}"))
}

/// Connects without letting a program started meanwhile inherit the socket. One that inherited
/// the ownership connection would keep the helper alive after the app quit.
fn connect(socket: &str, timeout: Duration) -> io::Result<UnixStream> {
    let stream = aiden_core::spawn_lock::with_spawn_lock(|| UnixStream::connect(socket))?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    Ok(stream)
}

fn exchange(mut stream: &UnixStream, token: &str, request: Request) -> Result<Response, HelperError> {
    let envelope = Envelope { token: token.to_owned(), request };
    write_json(&mut stream, &envelope).map_err(|error| HelperError::exchange(&error))?;
    match read_json(&mut stream) {
        Ok(Some(Response::Error { message })) if message == AUTHENTICATION_FAILED => {
            Err(HelperError::Registration(message))
        }
        Ok(Some(Response::Error { message })) => Err(HelperError::Request(message)),
        Ok(Some(response)) => Ok(response),
        Ok(None) => Err(HelperError::Unanswered("The terminal helper closed the connection.".to_owned())),
        Err(error) => Err(HelperError::exchange(&error)),
    }
}

fn ask(registration: &Registration, request: Request, timeout: Duration) -> Result<Response, HelperError> {
    // A socket takes no timeout of zero.
    let timeout = timeout.max(Duration::from_millis(10));
    let stream = connect(&registration.socket, timeout).map_err(|error| HelperError::connect(&error))?;
    exchange(&stream, &registration.token, request)
}

/// The registration in `directory`, if every path it names is private to this user.
fn read_registration(directory: &Path) -> Result<Registration, HelperError> {
    let file = directory.join(REGISTRATION_FILE);
    let private = |path: &Path, kind| assert_private(path, kind).map_err(|error| HelperError::path(&error));
    private(directory, Kind::Directory)?;
    private(&file, Kind::File)?;
    let text = fs::read(&file).map_err(|error| HelperError::path(&error))?;
    let registration: Registration = serde_json::from_slice(&text)
        .map_err(|error| HelperError::Protocol(format!("The terminal helper's registration is unreadable: {error}")))?;
    let socket = Path::new(&registration.socket);
    let Some(parent) = socket.parent().filter(|_| socket.is_absolute()) else {
        return Err(HelperError::Registration("The terminal helper's socket path is not absolute.".to_owned()));
    };
    private(parent, Kind::Directory)?;
    private(socket, Kind::Socket)?;
    Ok(registration)
}

impl Registration {
    /// Checked on the file alone, so nothing is sent to a helper of another kind.
    fn is_compatible(&self) -> Result<(), HelperError> {
        incompatibility(self.protocol, &self.implementation, self.revision)
            .map_or(Ok(()), |why| Err(HelperError::Protocol(why)))
    }
}

/// Whether what answers at `registration` is the helper it names. A mismatch means the socket
/// belongs to someone else, whatever the file says.
fn answers_as(registration: &Registration, timeout: Duration) -> Result<(), HelperError> {
    let pong = ask(registration, Request::Ping, timeout)?;
    let Response::Pong { instance_id, pid, protocol, implementation, revision } = &pong else {
        return Err(unexpected(&pong));
    };
    if let Some(why) = incompatibility(*protocol, implementation, *revision) {
        return Err(HelperError::Protocol(why));
    }
    if *instance_id != registration.instance_id || *pid != registration.pid {
        return Err(HelperError::Protocol("Another terminal helper answered.".to_owned()));
    }
    Ok(())
}

/// The compatible helper registered in `directory`, once it answers.
fn discover(directory: &Path, timeout: Duration) -> Result<Registration, HelperError> {
    let registration = read_registration(directory)?;
    registration.is_compatible()?;
    answers_as(&registration, timeout)?;
    Ok(registration)
}

fn claim(directory: &Path, registration: Registration, ticket: Option<String>) -> Result<Live, HelperError> {
    let owner = connect(&registration.socket, REQUEST_TIMEOUT).map_err(|error| HelperError::connect(&error))?;
    let request = Request::Own { instance_id: registration.instance_id.clone(), ticket };
    match exchange(&owner, &registration.token, request)? {
        Response::Owned => Ok(Live { directory: directory.to_owned(), registration, owner: Mutex::new(owner) }),
        response => Err(unexpected(&response)),
    }
}

fn pid_of(pid: u32) -> Option<Pid> {
    i32::try_from(pid).ok().filter(|pid| *pid > 1).and_then(Pid::from_raw)
}

/// Whether a process has this number. The helper collects its shells, so an ended one has none.
pub(crate) fn is_alive(pid: u32) -> bool {
    pid_of(pid)
        .is_some_and(|pid| matches!(rustix::process::test_kill_process(pid), Ok(()) | Err(rustix::io::Errno::PERM)))
}

fn signal(pid: u32, signal: Signal) {
    if let Some(pid) = pid_of(pid) {
        rustix::process::kill_process(pid, signal).ok();
    }
}

/// `verifyDaemonProcess`: the process with this number was started as the helper of `directory`.
fn runs_in(pid: u32, directory: &Path) -> bool {
    command_of(pid).is_some_and(|command| names_helper(&command, directory))
}

/// The helper registered in `directory` has ended. `false` when that is not certain.
fn has_ended(directory: &Path, instance_id: &str) -> bool {
    let Ok(registration) = read_registration(directory) else { return false };
    registration.instance_id == instance_id
        && (!is_alive(registration.pid)
            || command_of(registration.pid).is_some_and(|command| !names_helper(&command, directory)))
}

fn names_helper(command: &str, directory: &Path) -> bool {
    let Some(name) = directory.file_name().and_then(|name| name.to_str()) else { return false };
    command.contains(HELPER_BINARY) && command.contains("--runtime-dir") && command.contains(name)
}

/// The command line a process runs as, if it could be read.
fn command_of(pid: u32) -> Option<String> {
    let mut command = Command::new("/bin/ps");
    command.args(["-ww", "-p", &pid.to_string(), "-o", "command="]).stdin(Stdio::null()).stderr(Stdio::null());
    let output =
        aiden_core::spawn_lock::spawn(command.stdout(Stdio::piped())).and_then(Child::wait_with_output).ok()?;
    let line = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!line.is_empty()).then_some(line)
}

/// Checks that `binary` is a helper this app may start (`verifyOpencodePtyBinary`).
pub fn verify_binary(binary: &Path, trust: Trust) -> Result<(), HelperError> {
    let refuse = |why: String| Err(HelperError::Binary(format!("{}: {why}", binary.display())));
    let metadata = match fs::symlink_metadata(binary) {
        Ok(metadata) => metadata,
        Err(error) => return refuse(error.to_string()),
    };
    let mode = metadata.permissions().mode();
    let owned = [0, rustix::process::getuid().as_raw()].contains(&metadata.uid());
    if !metadata.is_file() {
        return refuse("the terminal helper is not a regular file".to_owned());
    }
    if mode & 0o111 == 0 {
        return refuse("the terminal helper is not executable".to_owned());
    }
    if !owned || mode & 0o022 != 0 {
        return refuse("another user could change the terminal helper".to_owned());
    }
    if trust == Trust::Packaged && cfg!(target_os = "macos") {
        let mut command = Command::new("/usr/bin/codesign");
        command.args(["--verify", "--strict", &format!("-R={MACOS_SIGNING_REQUIREMENT}")]).arg(binary);
        command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        let status = aiden_core::spawn_lock::spawn(&mut command).and_then(|mut child| child.wait());
        if !status.is_ok_and(|status| status.success()) {
            return refuse("the terminal helper is not signed by Aiden".to_owned());
        }
    }
    Ok(())
}

impl PtyHelper {
    pub fn new(config: Config, clock: Arc<dyn Clock>) -> Self {
        Self {
            config,
            clock,
            slot: Mutex::default(),
            turned: Condvar::new(),
            roster: Mutex::default(),
            started: Condvar::new(),
            leaving: AtomicBool::new(false),
        }
    }

    fn slot(&self) -> MutexGuard<'_, Slot> {
        self.slot.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn roster(&self) -> MutexGuard<'_, Roster> {
        self.roster.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits up to `limit` for the turn.
    fn take_turn(&self, limit: Duration) -> Option<Turn<'_>> {
        let (mut slot, _) = self
            .turned
            .wait_timeout_while(self.slot(), limit, |slot| slot.busy)
            .unwrap_or_else(PoisonError::into_inner);
        (!std::mem::replace(&mut slot.busy, true)).then(|| Turn(self))
    }

    fn handoff_path(&self) -> PathBuf {
        self.config.root.join(HANDOFF_FILE)
    }

    /// Whether an earlier app left anything here to adopt or to clean up.
    pub fn has_leftovers(&self) -> bool {
        fs::read_dir(&self.config.root).is_ok_and(|mut entries| entries.next().is_some())
    }

    /// Whether a helper is running for this app.
    pub fn is_live(&self) -> bool {
        self.slot().live.is_some()
    }

    fn live(&self) -> Result<Arc<Live>, HelperError> {
        self.slot().live.clone().ok_or_else(|| HelperError::Connect("The terminal helper is not running.".to_owned()))
    }

    /// Takes over the shells the last app handed off (`adoptHandoffIfPresent`). A handoff that
    /// expired, was tampered with or is refused is deleted, and its helper is stopped.
    pub fn adopt(&self) -> Adoption {
        let Some(turn) = self.take_turn(TURN_PATIENCE) else { return Adoption::NotYet };
        {
            // A new terminal may have come first.
            if let Some(handed) = self.take_handed() {
                return Adoption::Adopted(handed);
            }
            let slot = self.slot();
            if slot.closed || slot.live.is_some() {
                return Adoption::Nothing;
            }
        }
        self.adopt_in(&turn, &ADOPTION_RETRY_DELAYS)
    }

    /// Shells that a new terminal took over and nobody has been given yet.
    pub fn take_handed(&self) -> Option<Vec<HandedSession>> {
        self.slot().handed.take()
    }

    /// Whether the app is about to go, so nothing more is taken over.
    pub fn is_leaving(&self) -> bool {
        self.leaving.load(Ordering::SeqCst) || self.slot().closed
    }

    /// Leaves shells that are not taken over yet to the next app.
    pub fn leave(&self) {
        self.leaving.store(true, Ordering::SeqCst);
    }

    fn adopt_in(&self, _: &Turn<'_>, tries: &[Duration]) -> Adoption {
        let descriptor = match self.read_descriptor() {
            Ok(descriptor) => descriptor,
            Err(()) => {
                self.forget_handoff();
                self.reap_leftovers(None);
                return Adoption::Nothing;
            }
        };
        let Descriptor { directory, instance_id, ticket, expires_at, sessions, .. } = descriptor;
        let mut waited = false;
        for delay in tries {
            pause(*delay);
            if self.is_leaving() {
                return Adoption::NotYet;
            }
            if expires_at <= self.clock.now_ms() {
                waited = false;
                break;
            }
            let claimed = discover(&directory, ADOPTION_PING_TIMEOUT).and_then(|registration| {
                if registration.instance_id != instance_id {
                    return Err(HelperError::Registration("The terminal helper was replaced.".to_owned()));
                }
                claim(&directory, registration, Some(ticket.clone()))
            });
            match claimed {
                Ok(live) => {
                    self.roster().known.extend(sessions.iter().map(|session| session.id));
                    self.forget_handoff();
                    if self.set_live(live).is_err() {
                        return Adoption::Nothing;
                    }
                    self.reap_leftovers(Some(&directory));
                    return Adoption::Adopted(sessions);
                }
                // One that died takes its shells with it, and never answers.
                Err(error) if error.may_pass() && !has_ended(&directory, &instance_id) => waited = true,
                Err(_) => {
                    waited = false;
                    break;
                }
            }
        }
        if waited && expires_at > self.clock.now_ms() {
            self.slot().late = true;
            return Adoption::NotYet;
        }
        self.forget_handoff();
        self.reap_leftovers(None);
        Adoption::Nothing
    }

    /// Makes `live` this app's helper. One that came too late for a quit is stopped.
    fn set_live(&self, live: Live) -> Result<Arc<Live>, HelperError> {
        let live = Arc::new(live);
        {
            let mut slot = self.slot();
            if !slot.closed {
                slot.live = Some(Arc::clone(&live));
                return Ok(live);
            }
        }
        self.stop_live(&live);
        Err(HelperError::Closed)
    }

    fn stop_live(&self, live: &Live) {
        let Live { directory, registration, .. } = live;
        self.stop(Target { directory, registration: Some(registration.clone()), pid: None });
    }

    /// The handoff, if it is private, whole, unexpired and names a folder of ours.
    fn read_descriptor(&self) -> Result<Descriptor, ()> {
        let path = self.handoff_path();
        assert_private(&self.config.root, Kind::Directory).map_err(drop)?;
        assert_private(&path, Kind::File).map_err(drop)?;
        let descriptor: Descriptor = serde_json::from_slice(&fs::read(&path).map_err(drop)?).map_err(drop)?;
        let valid = descriptor.version == HANDOFF_VERSION
            && descriptor.expires_at > self.clock.now_ms()
            && is_contained_directory(&self.config.root, &descriptor.directory);
        if valid { Ok(descriptor) } else { Err(()) }
    }

    /// Ends the shells this app handed over when no other app will come for them: the update that
    /// was to restart it did not start. A no-op without a handoff, or once another app has them.
    pub fn end_handoff(&self) {
        let Ok(descriptor) = self.read_descriptor() else { return };
        let Descriptor { directory, instance_id, ticket, .. } = descriptor;
        let claimed = discover(&directory, REQUEST_TIMEOUT)
            .and_then(|registration| claim(&directory, Registration { instance_id, ..registration }, Some(ticket)));
        if let Ok(live) = claimed {
            self.forget_handoff();
            self.stop_live(&live);
        }
    }

    fn forget_handoff(&self) {
        drop(fs::remove_file(self.handoff_path()));
    }

    /// Stops helpers a crash or an expired handoff left behind (`reapStaleRuntimeDirs`).
    fn reap_leftovers(&self, keep: Option<&Path>) {
        if assert_private(&self.config.root, Kind::Directory).is_err() {
            return;
        }
        let Ok(entries) = fs::read_dir(&self.config.root) else { return };
        for directory in entries.flatten().map(|entry| entry.path()) {
            if Some(directory.as_path()) != keep && is_contained_directory(&self.config.root, &directory) {
                self.stop(Target { directory: &directory, registration: None, pid: None });
            }
        }
    }

    /// Asks a helper to end, then makes it (`stopDaemonProcess`). A process is signalled only
    /// when it answers as this helper now or its command line names this folder: a helper that
    /// ended earlier may have left its number to another program. The folder stays while a
    /// process known to be the helper is still there.
    fn stop(&self, target: Target<'_>) {
        let Target { directory, registration, pid } = target;
        let mut trusted = false;
        let registration = registration.or_else(|| read_registration(directory).ok());
        let pid = registration.as_ref().map(|registration| registration.pid).or(pid);
        if let Some(registration) = &registration
            && registration.is_compatible().is_ok()
            && answers_as(registration, REAP_PING_TIMEOUT).is_ok()
        {
            trusted = true;
            drop(ask(registration, Request::Shutdown, REAP_SHUTDOWN_TIMEOUT));
            self.wait_gone(pid, REAP_SHUTDOWN_TIMEOUT);
        }
        if let Some(pid) = pid.filter(|pid| is_alive(*pid)) {
            if !trusted && !runs_in(pid, directory) {
                // Some other program has the number now, so the helper is gone.
                self.remove(directory);
                return;
            }
            signal(pid, Signal::TERM);
            if !self.wait_gone(Some(pid), REAP_KILL_GRACE) {
                signal(pid, Signal::KILL);
                if !self.wait_gone(Some(pid), REAP_KILL_GRACE) {
                    return;
                }
            }
        }
        self.remove(directory);
        if let Some(registration) = registration {
            // Beside the registration it went with the folder; a short path is its own file.
            let socket = Path::new(&registration.socket);
            if assert_private(socket, Kind::Socket).is_ok() {
                drop(fs::remove_file(socket));
            }
        }
    }

    fn remove(&self, directory: &Path) {
        if is_contained_directory(&self.config.root, directory) {
            drop(fs::remove_dir_all(directory));
        }
    }

    fn wait_gone(&self, pid: Option<u32>, limit: Duration) -> bool {
        let Some(pid) = pid else { return true };
        let deadline = self.clock.monotonic() + limit;
        while is_alive(pid) {
            if self.clock.monotonic() >= deadline {
                return false;
            }
            pause(Duration::from_millis(10));
        }
        true
    }

    /// The running helper, or why there is none and none may be started.
    fn ready(&self) -> Option<Result<Arc<Live>, HelperError>> {
        let slot = self.slot();
        if slot.closed {
            return Some(Err(HelperError::Closed));
        }
        slot.live.clone().map(Ok).or_else(|| slot.incompatible.clone().map(Err))
    }

    /// The running helper. Without one, the last app's if it left one, or else a new one.
    fn ensure_live(&self) -> Result<Arc<Live>, HelperError> {
        if let Some(ready) = self.ready() {
            return ready;
        }
        let Some(turn) = self.take_turn(TURN_PATIENCE) else {
            return Err(HelperError::Connect("The terminal helper is still starting.".to_owned()));
        };
        if let Some(ready) = self.ready() {
            return ready;
        }
        if self.handoff_path().exists() {
            // Someone keeps asking a late one, so a new terminal does not wait long for it.
            let tries = if self.slot().late { &ADOPTION_RETRY_DELAYS[..1] } else { &ADOPTION_RETRY_DELAYS[..] };
            match self.adopt_in(&turn, tries) {
                Adoption::Adopted(handed) => self.slot().handed = Some(handed),
                Adoption::Nothing => {}
                // A second helper would leave the first one's shells to end with its ticket.
                Adoption::NotYet => {
                    let message = "The terminals from before the restart are still being taken over.";
                    return Err(HelperError::Connect(message.to_owned()));
                }
            }
            if let Some(ready) = self.ready() {
                return ready;
            }
        }
        if !self.slot().verified {
            verify_binary(&self.config.binary, self.config.trust)?;
            self.slot().verified = true;
        }
        match self.spawn() {
            Ok(live) => self.set_live(live),
            Err(error) => {
                if matches!(error, HelperError::Protocol(_)) {
                    self.slot().incompatible = Some(error.clone());
                }
                Err(error)
            }
        }
    }

    fn spawn(&self) -> Result<Live, HelperError> {
        ensure_private_directory(&self.config.root).map_err(|error| HelperError::Spawn(error.to_string()))?;
        let name = RandomIds.uuid();
        let directory = self.config.root.join(&name);
        let mut command = Command::new(&self.config.binary);
        command
            .args(["daemon", "--runtime-dir"])
            .arg(&self.config.root)
            .args(["--name", &name, "--handoff-ttl-ms"])
            .arg(self.config.handoff_ttl.as_millis().to_string())
            // Shells get their environment with each request. The app's may hold keys.
            .env_clear()
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .current_dir("/")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut child =
            aiden_core::spawn_lock::spawn(&mut command).map_err(|error| HelperError::Spawn(error.to_string()))?;
        let pid = child.id();
        let started = self.wait_ready(&mut child, &directory);
        // Collected when it ends, so a finished helper does not look alive.
        let reaper = std::thread::Builder::new().name("aiden-pty-reap".to_owned()).spawn(move || drop(child.wait()));
        if started.is_err() || reaper.is_err() {
            self.stop(Target { directory: &directory, registration: None, pid: Some(pid) });
        }
        reaper.map_err(|error| HelperError::Spawn(error.to_string()))?;
        // It has no shells yet, so whatever went wrong one can start without it.
        started.map_err(|error| match error {
            HelperError::Request(message) | HelperError::Unanswered(message) => HelperError::Spawn(message),
            error => error,
        })
    }

    fn wait_ready(&self, child: &mut Child, directory: &Path) -> Result<Live, HelperError> {
        let deadline = self.clock.monotonic() + STARTUP_TIMEOUT;
        loop {
            let found = discover(directory, REQUEST_TIMEOUT);
            match found.and_then(|registration| claim(directory, registration, None)) {
                Err(error) if error.may_pass() && self.clock.monotonic() < deadline => {}
                outcome => return outcome,
            }
            if !matches!(child.try_wait(), Ok(None)) {
                return Err(HelperError::Spawn("The terminal helper ended as it started.".to_owned()));
            }
            pause(Duration::from_millis(5));
        }
    }

    fn request(&self, live: &Live, request: Request) -> Result<Response, HelperError> {
        ask(&live.registration, request, REQUEST_TIMEOUT)
    }

    /// Starts a shell, and the helper first if needed. If the helper died since it last answered,
    /// a new one takes its place once.
    pub fn create(&self, request: &CreatePty) -> Result<ProcessInfo, HelperError> {
        self.roster().starting.push(request.group_id.clone());
        let _starting = Starting { helper: self, group_id: request.group_id.clone() };
        let mut retried = false;
        loop {
            let live = self.ensure_live()?;
            match self.request(&live, Request::CreatePty(request.clone())) {
                Ok(Response::Created { process }) => {
                    self.roster().known.insert(process.id);
                    return Ok(process);
                }
                Ok(response) => return Err(unexpected(&response)),
                Err(error) if !retried && self.is_gone(&live, &error) => {
                    retried = true;
                    self.abandon(&live);
                }
                Err(error) => return Err(error),
            }
        }
    }

    /// Forgets a helper that died and removes what it left.
    fn abandon(&self, dead: &Arc<Live>) {
        let was_live = self.slot().live.take_if(|live| Arc::ptr_eq(live, dead)).is_some();
        if was_live {
            self.stop_live(dead);
        }
    }

    /// Whether `error` came from a helper that has ended, and its shells with it.
    fn is_gone(&self, live: &Live, error: &HelperError) -> bool {
        error.may_pass() && self.wait_gone(Some(live.registration.pid), REAP_KILL_GRACE)
    }

    /// The shells of every workspace, or of one.
    pub fn list(&self, group_id: Option<&str>) -> Result<Vec<ProcessInfo>, HelperError> {
        self.list_within(group_id, REQUEST_TIMEOUT)
    }

    fn list_within(&self, group_id: Option<&str>, limit: Duration) -> Result<Vec<ProcessInfo>, HelperError> {
        let Ok(live) = self.live() else { return Ok(Vec::new()) };
        match ask(&live.registration, Request::List { mode: Some("pty".to_owned()) }, limit) {
            Ok(Response::Processes { processes }) => {
                Ok(processes.into_iter().filter(|p| group_id.is_none_or(|group| p.group_id == group)).collect())
            }
            Ok(response) => Err(unexpected(&response)),
            Err(error) if self.is_gone(&live, &error) => Ok(Vec::new()),
            Err(error) => Err(error),
        }
    }

    /// The running shells nothing in this app knows of, such as one whose start was not answered.
    /// Each is given out once: it is the caller's to show or to end. Waits at most about `limit`.
    pub fn strays(&self, group_id: Option<&str>, limit: Duration) -> Result<Vec<ProcessInfo>, HelperError> {
        let deadline = self.clock.monotonic() + limit;
        let left = || deadline.saturating_sub(self.clock.monotonic());
        let starts = |roster: &mut Roster| roster.starting.iter().any(|one| group_id.is_none_or(|group| one == group));
        let (mut roster, listed) = loop {
            // A shell whose start is not answered yet may be missing from the list, or be in it
            // before it is known.
            let was_starting = starts(&mut self.roster());
            let listed = self.list_within(group_id, left())?;
            let (roster, waited) =
                self.started.wait_timeout_while(self.roster(), left(), starts).unwrap_or_else(PoisonError::into_inner);
            if waited.timed_out() {
                return Err(HelperError::Unanswered("A terminal is still starting.".to_owned()));
            }
            if !was_starting {
                break (roster, listed);
            }
        };
        let running = listed.into_iter().filter(|process| process.lifecycle == Lifecycle::Running);
        Ok(running.filter(|process| roster.known.insert(process.id)).collect())
    }

    /// Whether the helper still runs this shell, as far as anyone can tell.
    pub(super) fn still_runs(&self, id: u64) -> bool {
        self.list(None)
            .map_or(true, |shells| shells.iter().any(|shell| shell.id == id && shell.lifecycle == Lifecycle::Running))
    }

    /// Takes control of a shell, reading its output from `offset`, or from the oldest the helper
    /// still has. With `checkpoint` the answer also has the screen as it is after that output,
    /// taken in the same moment, so no output can come in between however fast the shell writes.
    pub fn attach(
        &self,
        id: u64,
        attachment_id: &str,
        offset: u64,
        checkpoint: bool,
    ) -> Result<Attachment, HelperError> {
        let live = self.live()?;
        let stream =
            connect(&live.registration.socket, REQUEST_TIMEOUT).map_err(|error| HelperError::connect(&error))?;
        let request = Request::Subscribe {
            id,
            offset,
            attachment_id: attachment_id.to_owned(),
            role: Role::Controller,
            takeover: true,
            checkpoint,
        };
        match exchange(&stream, &live.registration.token, request)? {
            Response::Attached { process, role, available_offset, replay_base64, checkpoint_base64, .. } => {
                let unreadable = |error| HelperError::exchange(&error);
                let replay = decode_base64(&replay_base64).map_err(unreadable)?;
                let checkpoint = checkpoint_base64.as_deref().map(decode_base64).transpose().map_err(unreadable)?;
                // A quiet shell sends nothing for as long as it likes.
                stream.set_read_timeout(None).map_err(|error| HelperError::exchange(&error))?;
                Ok(Attachment { process, role, replay_from: available_offset, replay, checkpoint, stream })
            }
            response => Err(unexpected(&response)),
        }
    }

    fn expect_ok(&self, request: Request) -> Result<(), HelperError> {
        match self.request(&*self.live()?, request)? {
            Response::Ok => Ok(()),
            response => Err(unexpected(&response)),
        }
    }

    pub fn input(&self, id: u64, attachment_id: &str, size: (u16, u16), bytes: &[u8]) -> Result<(), HelperError> {
        let data_base64 = super::protocol::encode_base64(bytes);
        let attachment_id = attachment_id.to_owned();
        self.expect_ok(Request::Input { id, attachment_id, cols: size.0, rows: size.1, data_base64 })
    }

    pub fn resize(&self, id: u64, attachment_id: &str, size: (u16, u16)) -> Result<(), HelperError> {
        self.expect_ok(Request::Resize {
            id,
            attachment_id: Some(attachment_id.to_owned()),
            cols: size.0,
            rows: size.1,
        })
    }

    /// Hangs a shell up. The helper kills it if it does not end.
    pub fn terminate(&self, id: u64) -> Result<(), HelperError> {
        self.expect_ok(Request::Terminate { id })
    }

    /// Hangs a shell up and waits until it is gone, however long the helper takes to answer.
    pub fn end(&self, id: u64) {
        while !self.slot().closed {
            if self.terminate(id).is_ok() {
                self.wait_ended(id);
            }
            if !self.still_runs(id) {
                return;
            }
            pause(END_PAUSE);
        }
    }

    /// Waits for a terminated shell to be gone, for as long as the helper gives it.
    fn wait_ended(&self, id: u64) {
        let deadline = self.clock.monotonic() + ENDED_TIMEOUT;
        while self.clock.monotonic() < deadline
            && self.list(None).is_ok_and(|shells| shells.iter().any(|shell| shell.id == id))
        {
            pause(Duration::from_millis(25));
        }
    }

    /// Asks the helper to keep the shells for the next app, and tells that app where they are.
    /// `false` when no helper runs. Call it only when a restart is certain to follow. An error ends
    /// the shells, so it waits for a busy helper as long as `limit`, and asks only once: a second
    /// ticket would replace the one a late first answer brings.
    pub fn prepare_handoff(&self, sessions: Vec<HandedSession>, limit: Duration) -> Result<bool, HelperError> {
        let Ok(live) = self.live() else { return Ok(false) };
        let deadline = self.clock.monotonic() + limit;
        let answer = {
            let owner = live.owner.lock().unwrap_or_else(PoisonError::into_inner);
            // A socket takes no timeout of zero.
            let patience = Some(limit.max(Duration::from_millis(10)));
            owner.set_read_timeout(patience).map_err(|error| HelperError::connect(&error))?;
            exchange(&owner, &live.registration.token, Request::PrepareHandoff)?
        };
        let Response::Handoff { ticket, expires_at } = answer else { return Err(unexpected(&answer)) };
        let latest = self.clock.now_ms() + i64::try_from(self.config.handoff_ttl.as_millis()).unwrap_or(0);
        let descriptor = Descriptor {
            version: HANDOFF_VERSION,
            directory: live.directory.clone(),
            instance_id: live.registration.instance_id.clone(),
            ticket,
            expires_at: expires_at.min(latest),
            sessions,
        };
        let text = serde_json::to_vec_pretty(&descriptor).map_err(|error| HelperError::Protocol(error.to_string()))?;
        loop {
            match write_private(&self.handoff_path(), &text) {
                Ok(()) => return Ok(true),
                Err(error) if self.clock.monotonic() >= deadline => {
                    return Err(HelperError::Connect(error.to_string()));
                }
                Err(_) => pause(HANDOFF_WRITE_PAUSE),
            }
        }
    }

    /// Lets go of a helper whose shells were handed off. It waits for the next app.
    pub fn release(&self) {
        let mut slot = self.slot();
        slot.closed = true;
        slot.live = None;
    }

    /// Ends every shell and the helper (`shutdown`). Nothing can be started afterwards.
    pub fn shutdown(&self) {
        let live = {
            let mut slot = self.slot();
            slot.closed = true;
            slot.live.take()
        };
        self.forget_handoff();
        if let Some(live) = live {
            self.stop_live(&live);
        }
        self.reap_leftovers(None);
    }
}
