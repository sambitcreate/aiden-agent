//! The PTY helper itself: it owns the shells so they outlive the app that started them.
//!
//! It serves one app. The app holds an ownership connection open; when that closes, the helper
//! hangs up every shell and exits, so a crash or a quit leaves nothing behind. Only a handoff
//! ticket, asked for just before a planned restart, keeps the shells for [`HANDOFF_TTL_MS`] while
//! the next app starts and claims them.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::net::Shutdown;
use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use aiden_core::{Clock, IdSource, RandomIds, SystemClock};
use rustix::event::{PollFd, PollFlags, poll};
use rustix::process::Signal;

use super::private::{ensure_private_directory, socket_path, write_private};
use super::protocol::{
    AUTHENTICATION_FAILED, CreatePty, Envelope, HANDOFF_TTL_MS, IMPLEMENTATION, PROTOCOL_VERSION, REVISION,
    Registration, Request, Response, StreamEvent, decode_base64, encode_base64, read_json, write_json, write_output,
};
use super::shell::{Attached, Next, Shell, Subscription};
use crate::pty::KILL_GRACE_MS;
use crate::vt::VtScreen;

/// The registration's file name.
pub const REGISTRATION_FILE: &str = "service.json";
/// How long the app that started the helper has to claim it.
const STARTUP_CLAIM: Duration = Duration::from_secs(10);
/// How long all shells together have to exit when the helper stops. The app allows it 1.5 s.
const STOP_GRACE: Duration = Duration::from_millis(1_000);
const MAX_CONNECTIONS: usize = 128;
const MAX_SHELLS: usize = 64;
/// Shell output per frame.
const OUTPUT_FRAME_BYTES: usize = 64 * 1024;
/// A checkpoint this size still fits a frame with all the output kept, once both are base64.
const MAX_CHECKPOINT_BYTES: usize = 4 * 1024 * 1024;
const MAX_CHECKPOINT_SCROLLBACK_BYTES: usize = 3 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct Options {
    /// The private folder that holds one folder per helper.
    pub root: PathBuf,
    /// This helper's folder name.
    pub name: String,
    /// How long shells wait for a restarted app; never more than [`HANDOFF_TTL_MS`].
    pub handoff_ttl: Duration,
}

struct Ticket {
    secret: String,
    deadline: Duration,
}

/// What let a connection own the helper: the ticket, or being the first to ask.
struct Claim {
    ticket: Option<Ticket>,
    first: bool,
}

#[derive(Default)]
struct Life {
    /// The connection that owns the helper.
    owner: Option<u64>,
    claimed: bool,
    ticket: Option<Ticket>,
    connections: u64,
    stop: bool,
}

struct Daemon {
    instance_id: String,
    token: String,
    launcher: PathBuf,
    handoff_ttl: Duration,
    clock: Arc<dyn Clock>,
    life: Mutex<Life>,
    life_changed: Condvar,
    shells: Mutex<(u64, BTreeMap<u64, Arc<Shell>>)>,
    open_connections: AtomicUsize,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether two secrets are equal, in time that does not tell where they differ.
fn same_secret(left: &str, right: &str) -> bool {
    left.len() == right.len() && left.bytes().zip(right.bytes()).fold(0, |acc, (a, b)| acc | (a ^ b)) == 0
}

/// This program, to start shells through. Linux keeps its own copy even after an update replaces
/// the file; on macOS the replacement is used, which is why `exec` must keep its meaning.
fn launcher() -> io::Result<PathBuf> {
    if cfg!(target_os = "linux") { Ok(PathBuf::from("/proc/self/exe")) } else { std::env::current_exe() }
}

/// `screen`'s checkpoint, with less scrollback (or, for a huge screen of single-cell colours,
/// only its text) if the whole one would not fit a frame.
pub(super) fn fit_checkpoint(screen: &VtScreen) -> Vec<u8> {
    [MAX_CHECKPOINT_SCROLLBACK_BYTES, 0]
        .into_iter()
        .map(|scrollback| screen.checkpoint(scrollback))
        .find(|checkpoint| checkpoint.len() <= MAX_CHECKPOINT_BYTES)
        .unwrap_or_else(|| screen.visible_text().replace('\n', "\r\n").into_bytes())
}

/// Each helper numbers its shells from its own start, so a window that lost its helper cannot
/// find another window's shell in the next one.
fn first_shell_id(instance_id: &str) -> u64 {
    let start = instance_id.get(..8).and_then(|digits| u64::from_str_radix(digits, 16).ok());
    (start.unwrap_or_default() << 16) + 1
}

/// Runs a helper until its app is gone. Everything it wrote is removed on the way out.
pub fn run(options: &Options) -> io::Result<()> {
    let name_is_safe = !options.name.is_empty()
        && options.name.len() <= 64
        && options.name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    if !name_is_safe {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid terminal helper name"));
    }
    // Leave the app's session, so nothing that ends the app's process group ends the shells.
    rustix::process::setsid().ok();
    ensure_private_directory(&options.root)?;
    let directory = options.root.join(&options.name);
    // Private from the first moment: the app may look at it before anything else happens here.
    fs::DirBuilder::new().mode(0o700).create(&directory)?;
    ensure_private_directory(&directory)?;
    let socket = socket_path(&directory, &options.name)?;
    let served = serve(options, &directory, &socket);
    for file in [&socket, &directory.join(REGISTRATION_FILE)] {
        drop(fs::remove_file(file));
    }
    drop(fs::remove_dir(&directory));
    served
}

fn serve(options: &Options, directory: &Path, socket: &Path) -> io::Result<()> {
    let listener = aiden_core::spawn_lock::with_spawn_lock(|| UnixListener::bind(socket))?;
    fs::set_permissions(socket, fs::Permissions::from_mode(0o600))?;
    listener.set_nonblocking(true)?;
    let ids = RandomIds;
    let instance_id = ids.uuid();
    let daemon = Arc::new(Daemon {
        shells: Mutex::new((first_shell_id(&instance_id), BTreeMap::new())),
        instance_id,
        token: format!("{}{}", ids.uuid(), ids.uuid()),
        launcher: launcher()?,
        handoff_ttl: options.handoff_ttl.min(Duration::from_millis(HANDOFF_TTL_MS)),
        clock: Arc::new(SystemClock::new()),
        life: Mutex::default(),
        life_changed: Condvar::new(),
        open_connections: AtomicUsize::new(0),
    });
    let registration = Registration {
        instance_id: daemon.instance_id.clone(),
        pid: std::process::id(),
        protocol: PROTOCOL_VERSION,
        socket: socket.to_string_lossy().into_owned(),
        token: daemon.token.clone(),
        features: vec!["handoff".to_owned(), "seed".to_owned()],
        implementation: IMPLEMENTATION.to_owned(),
        revision: REVISION,
    };
    let accepting = Arc::clone(&daemon);
    std::thread::Builder::new().name("aiden-pty-accept".to_owned()).spawn(move || accepting.accept(&listener))?;
    write_private(&directory.join(REGISTRATION_FILE), &serde_json::to_vec_pretty(&registration)?)?;
    daemon.supervise();
    daemon.stop_shells();
    Ok(())
}

impl Daemon {
    /// Returns once nobody owns the helper and nobody may still come to claim it.
    fn supervise(&self) {
        let startup = self.clock.monotonic() + STARTUP_CLAIM;
        let mut life = lock(&self.life);
        while !life.stop {
            let now = self.clock.monotonic();
            let deadline = match (&life.owner, &life.ticket) {
                (Some(_), _) => None,
                (None, Some(ticket)) => Some(ticket.deadline),
                (None, None) if !life.claimed => Some(startup),
                (None, None) => return,
            };
            life = match deadline {
                None => self.life_changed.wait(life).unwrap_or_else(PoisonError::into_inner),
                Some(deadline) if deadline <= now => return,
                Some(deadline) => {
                    let waited = self.life_changed.wait_timeout(life, deadline - now);
                    waited.unwrap_or_else(PoisonError::into_inner).0
                }
            };
        }
    }

    fn stop(&self) {
        lock(&self.life).stop = true;
        self.life_changed.notify_all();
    }

    /// Hangs every shell up, as closing a terminal does, and kills what is left after the grace.
    fn stop_shells(&self) {
        let shells: Vec<Arc<Shell>> = lock(&self.shells).1.values().cloned().collect();
        for shell in &shells {
            shell.signal(Signal::HUP);
        }
        let deadline = self.clock.monotonic() + STOP_GRACE;
        for shell in &shells {
            if !shell.wait_exited(deadline.saturating_sub(self.clock.monotonic())) {
                shell.signal(Signal::KILL);
            }
        }
    }

    fn accept(self: &Arc<Self>, listener: &UnixListener) {
        loop {
            poll(&mut [PollFd::new(listener, PollFlags::IN)], None).ok();
            // macOS sets close-on-exec after accepting, so no shell may start in between.
            let accepted = aiden_core::spawn_lock::with_spawn_lock(|| listener.accept());
            let Ok((stream, _)) = accepted else { continue };
            if stream.set_nonblocking(false).is_err() {
                continue;
            }
            if self.open_connections.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
                self.open_connections.fetch_sub(1, Ordering::SeqCst);
                continue;
            }
            let daemon = Arc::clone(self);
            let started = std::thread::Builder::new().name("aiden-pty-client".to_owned()).spawn(move || {
                let id = {
                    let mut life = lock(&daemon.life);
                    life.connections += 1;
                    life.connections
                };
                // A client that breaks the protocol only loses its connection.
                drop(daemon.serve_connection(&stream, id));
                daemon.release(id);
                daemon.open_connections.fetch_sub(1, Ordering::SeqCst);
            });
            if started.is_err() {
                self.open_connections.fetch_sub(1, Ordering::SeqCst);
            }
        }
    }

    fn serve_connection(self: &Arc<Self>, mut stream: &UnixStream, connection: u64) -> io::Result<()> {
        loop {
            let envelope = match read_json::<Envelope>(&mut stream) {
                Ok(Some(envelope)) => envelope,
                Ok(None) => return Ok(()),
                Err(error) => {
                    let message = "invalid request".to_owned();
                    drop(write_json(&mut stream, &Response::Error { message }));
                    return Err(error);
                }
            };
            if !same_secret(&envelope.token, &self.token) {
                let message = AUTHENTICATION_FAILED.to_owned();
                return write_json(&mut stream, &Response::Error { message });
            }
            match envelope.request {
                Request::Subscribe { id, offset, attachment_id, role, takeover, checkpoint } => match self.shell(id) {
                    // From here on the connection carries the shell's output.
                    Ok(shell) => {
                        let attached = shell.attach(&attachment_id, offset, role, takeover, checkpoint);
                        return stream_output(stream, &shell, attached);
                    }
                    Err(message) => write_json(&mut stream, &Response::Error { message })?,
                },
                Request::Shutdown => {
                    let answered = write_json(&mut stream, &Response::Ok);
                    self.stop();
                    return answered;
                }
                Request::Own { instance_id, ticket } => {
                    let claim = match self.own(connection, &instance_id, ticket.as_deref()) {
                        Ok(claim) => claim,
                        Err(message) => {
                            write_json(&mut stream, &Response::Error { message })?;
                            continue;
                        }
                    };
                    if let Err(error) = write_json(&mut stream, &Response::Owned) {
                        // The app gave up waiting. It asks again, so its ticket must still work.
                        self.disown(connection, claim);
                        return Err(error);
                    }
                }
                request => {
                    let response = self.answer(request, connection);
                    let response = response.unwrap_or_else(|message| Response::Error { message });
                    let answered = write_json(&mut stream, &response);
                    if let (Err(_), Response::Created { process }) = (&answered, &response) {
                        // The app gave up waiting, so nobody will ever know of this shell.
                        drop(self.terminate(process.id));
                    }
                    answered?;
                }
            }
        }
    }

    fn answer(self: &Arc<Self>, request: Request, connection: u64) -> Result<Response, String> {
        Ok(match request {
            Request::Ping => Response::Pong {
                instance_id: self.instance_id.clone(),
                pid: std::process::id(),
                protocol: PROTOCOL_VERSION,
                implementation: IMPLEMENTATION.to_owned(),
                revision: REVISION,
            },
            Request::CreatePty(request) => Response::Created { process: self.create(request)?.info() },
            Request::List { mode } => {
                let listed = mode.is_none_or(|mode| mode == "pty");
                let shells: Vec<Arc<Shell>> = lock(&self.shells).1.values().filter(|_| listed).cloned().collect();
                Response::Processes { processes: shells.iter().map(|shell| shell.info()).collect() }
            }
            Request::Get { id } => Response::Process { process: self.shell(id)?.info_with_foreground() },
            Request::Input { id, attachment_id, cols, rows, data_base64 } => {
                let bytes = decode_base64(&data_base64).map_err(|error| error.to_string())?;
                self.shell(id)?.type_input(&attachment_id, cols, rows, bytes)?;
                Response::Ok
            }
            Request::Resize { id, attachment_id, cols, rows } => {
                self.shell(id)?.resize(attachment_id.as_deref(), cols, rows)?;
                Response::Ok
            }
            Request::Snapshot { id } => {
                let (process, (text, checkpoint, cursor)) = self
                    .shell(id)?
                    .snapshot(|screen| (screen.visible_text(), fit_checkpoint(screen), screen.visible_cursor()));
                let (cursor_x, cursor_y) = cursor.unwrap_or_default();
                Response::Snapshot { process, text, checkpoint_base64: encode_base64(&checkpoint), cursor_x, cursor_y }
            }
            Request::Terminate { id } => {
                self.terminate(id)?;
                Response::Ok
            }
            Request::PrepareHandoff => self.prepare_handoff(connection)?,
            Request::Own { .. } | Request::Subscribe { .. } | Request::Shutdown => {
                return Err("invalid request".to_owned());
            }
        })
    }

    /// Makes `connection` the owner: the first one to ask, or the one with the handoff ticket.
    /// Returns what let it, for [`Self::disown`].
    fn own(&self, connection: u64, instance_id: &str, ticket: Option<&str>) -> Result<Claim, String> {
        if instance_id != self.instance_id {
            return Err("this is another terminal helper".to_owned());
        }
        let now = self.clock.monotonic();
        let mut life = lock(&self.life);
        let allowed = match ticket {
            None => !life.claimed,
            Some(ticket) => {
                life.ticket.as_ref().is_some_and(|held| held.deadline > now && same_secret(&held.secret, ticket))
            }
        };
        if life.stop || !allowed {
            return Err("this terminal helper belongs to another app".to_owned());
        }
        // A ticket works once.
        let claim = Claim { ticket: life.ticket.take(), first: !life.claimed };
        life.claimed = true;
        life.owner = Some(connection);
        self.life_changed.notify_all();
        Ok(claim)
    }

    /// Undoes [`Self::own`] for an app that never heard of it.
    fn disown(&self, connection: u64, claim: Claim) {
        let mut life = lock(&self.life);
        if life.owner == Some(connection) {
            life.owner = None;
            life.ticket = claim.ticket;
            life.claimed = !claim.first;
            self.life_changed.notify_all();
        }
    }

    fn release(&self, connection: u64) {
        let mut life = lock(&self.life);
        if life.owner == Some(connection) {
            life.owner = None;
            self.life_changed.notify_all();
        }
    }

    fn prepare_handoff(&self, connection: u64) -> Result<Response, String> {
        let mut life = lock(&self.life);
        if life.owner != Some(connection) {
            return Err("only the app that owns the terminals can hand them over".to_owned());
        }
        let secret = format!("{}{}", RandomIds.uuid(), RandomIds.uuid());
        life.ticket = Some(Ticket { secret: secret.clone(), deadline: self.clock.monotonic() + self.handoff_ttl });
        let ttl = i64::try_from(self.handoff_ttl.as_millis()).unwrap_or(0);
        Ok(Response::Handoff { ticket: secret, expires_at: self.clock.now_ms() + ttl })
    }

    fn shell(&self, id: u64) -> Result<Arc<Shell>, String> {
        lock(&self.shells).1.get(&id).cloned().ok_or_else(|| format!("no terminal {id}"))
    }

    fn create(&self, request: CreatePty) -> Result<Arc<Shell>, String> {
        let seed = request.seed_base64.as_deref().map(decode_base64).transpose().map_err(|error| error.to_string())?;
        let id = {
            let mut shells = lock(&self.shells);
            if shells.1.len() >= MAX_SHELLS {
                return Err("too many terminals are open".to_owned());
            }
            shells.0 += 1;
            shells.0 - 1
        };
        let clock = Arc::clone(&self.clock);
        let shell = Shell::start(id, request, &seed.unwrap_or_default(), &self.launcher, clock)
            .map_err(|error| format!("Could not start the shell: {error}"))?;
        lock(&self.shells).1.insert(id, Arc::clone(&shell));
        if lock(&self.life).stop {
            // The helper was told to stop while the shell started.
            shell.signal(Signal::KILL);
            return Err("the terminal helper is closing".to_owned());
        }
        Ok(shell)
    }

    /// Hangs the shell up and forgets it once it is gone.
    fn terminate(self: &Arc<Self>, id: u64) -> Result<(), String> {
        let shell = self.shell(id)?;
        shell.signal(Signal::HUP);
        let daemon = Arc::clone(self);
        let closing = std::thread::Builder::new().name("aiden-pty-close".to_owned()).spawn({
            let shell = Arc::clone(&shell);
            move || {
                if !shell.wait_exited(Duration::from_millis(KILL_GRACE_MS)) {
                    shell.signal(Signal::KILL);
                    shell.wait_exited(Duration::from_millis(KILL_GRACE_MS));
                }
                lock(&daemon.shells).1.remove(&id);
            }
        });
        if closing.is_err() {
            shell.signal(Signal::KILL);
            lock(&self.shells).1.remove(&id);
        }
        Ok(())
    }
}

/// Sends the shell's output down `stream` until either side ends. The shell does not notice.
fn stream_output(
    mut stream: &UnixStream,
    shell: &Arc<Shell>,
    (attached, subscription): (Attached, Subscription),
) -> io::Result<()> {
    let subscription = Arc::new(Mutex::new(subscription));
    let response = Response::Attached {
        process: attached.process,
        role: attached.role,
        generation: attached.generation,
        requested_offset: attached.requested,
        available_offset: attached.available,
        end_offset: attached.end,
        truncated: attached.available > attached.requested,
        replay_base64: encode_base64(&attached.replay),
        checkpoint_base64: attached.checkpoint.as_deref().map(encode_base64),
    };
    let sent = write_json(&mut stream, &response).and_then(|()| {
        // The client says nothing more: a read that returns means it is gone.
        let watched = stream.try_clone()?;
        let (watched_shell, watched_subscription) = (Arc::clone(shell), Arc::clone(&subscription));
        std::thread::Builder::new().name("aiden-pty-detach".to_owned()).spawn(move || {
            drop(io::copy(&mut &watched, &mut io::sink()));
            watched_shell.detach(&watched_subscription);
        })?;
        send_output(stream, shell, &subscription)
    });
    shell.detach(&subscription);
    // Also ends the watching thread's read.
    drop(stream.shutdown(Shutdown::Both));
    sent
}

fn send_output(mut stream: &UnixStream, shell: &Shell, subscription: &Mutex<Subscription>) -> io::Result<()> {
    loop {
        let event = match shell.next(subscription, OUTPUT_FRAME_BYTES) {
            Next::Output { start, data } => {
                write_output(&mut stream, start, &data)?;
                continue;
            }
            Next::Resized { cols, rows, generation, checkpoint } => {
                StreamEvent::Resized { cols, rows, generation, checkpoint_base64: encode_base64(&checkpoint) }
            }
            Next::ControllerChanged { attachment_id, generation } => {
                StreamEvent::ControllerChanged { attachment_id, generation }
            }
            Next::Exited { exit_code, signal, final_offset } => {
                return write_json(&mut stream, &StreamEvent::Exited { exit_code, signal, final_offset });
            }
            Next::Lost | Next::Detached => return Ok(()),
        };
        write_json(&mut stream, &event)?;
    }
}
