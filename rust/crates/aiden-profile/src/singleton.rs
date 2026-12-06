//! Chromium `ProcessSingleton` participation (storage.md 3.7), so the Rust app and the
//! Electron app never run on one profile at the same time, and a second launch of either
//! brings the running one forward.
//!
//! # Wire format (verified)
//!
//! Recorded on 2026-12-05 against the Electron that `package.json` pins (43.8.4, macOS 27,
//! `node_modules/electron`) with `rust/tools/ts-fixtures/storage/singleton-probe.mjs`, which
//! drives a windowless Electron main script that calls `app.requestSingleInstanceLock()`
//! exactly as `main/index.ts:338` does:
//!
//! - userData holds three symlinks. `SingletonLock -> <hostname>-<pid>` (the hostname is
//!   `gethostname(2)` and may contain `-`, so the pid follows the last `-`);
//!   `SingletonCookie -> <random u64 in decimal>`; `SingletonSocket -> <dir>/SingletonSocket`
//!   where `<dir>` is a fresh `$TMPDIR/scoped_dirXXXXXX` (mode 0700) that also holds a
//!   `SingletonCookie` symlink with the same cookie.
//! - A second launch connects to the socket and writes
//!   `START\0<cwd>\0<argc>\0<argv[0]>\0…\0<argv[argc-1]>` with no trailing NUL. When the caller
//!   passes additional data, `\0<size>\0<size bytes of a Blink structured clone>` follows; Aiden
//!   passes none, so its frame ends after the last argument.
//! - The client then half-closes the socket (`shutdown(SHUT_WR)`); the holder parses only at
//!   end of input. A client that keeps its write side open makes the Electron holder abort
//!   (observed `SIGTRAP`), so [`activate`] always half-closes.
//! - The holder replies `ACK` (3 bytes) and closes; Electron's `second-instance` event fires
//!   with the parsed argv and working directory, and `additionalData` `null`. Aiden's handler
//!   shows the main window (`main/index.ts:2615`).
//! - Before connecting, the client compares the profile cookie with the socket folder's cookie;
//!   a mismatch means a stale socket. A lock naming a dead pid on this host is stale and may be
//!   taken over. Electron kills an unresponsive holder only when the holder runs Electron's own
//!   executable, which a Rust holder does not; the holder still answers promptly.
//!
//! Both directions are exercised by the ignored `singleton_electron` test (it launches a
//! windowless Electron, so it runs on request only).

use std::fs;
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use aiden_core::IdSource;

/// `SingletonLock`.
pub const LOCK_NAME: &str = "SingletonLock";
/// `SingletonCookie`.
pub const COOKIE_NAME: &str = "SingletonCookie";
/// `SingletonSocket`.
pub const SOCKET_NAME: &str = "SingletonSocket";
/// The start token.
pub const START_TOKEN: &str = "START";
/// The holder's acknowledgement.
pub const ACK: &[u8] = b"ACK";
/// Largest message a holder reads (Chromium's `kMaxMessageLength`).
pub const MAX_MESSAGE_BYTES: usize = 32 * 1024;
/// How long a holder waits for a client to finish its message.
pub const READ_TIMEOUT: Duration = Duration::from_secs(5);

/// Errors from the singleton protocol.
#[derive(Debug, thiserror::Error)]
pub enum SingletonError {
    /// The profile is held by a process on another computer (shared home folder).
    #[error("the profile is in use on another computer ({host})")]
    OtherHost {
        /// The host named in the lock.
        host: String,
    },
    /// A live process on this computer holds the profile.
    #[error("the profile is in use by process {pid}")]
    Held {
        /// The holder's pid.
        pid: u32,
    },
    /// The holder did not answer `ACK`.
    #[error("the running app did not acknowledge")]
    NoAck,
    /// The socket's cookie does not match the profile's: the socket is stale.
    #[error("the running app's socket is stale")]
    StaleSocket,
    /// A malformed start message.
    #[error("malformed start message")]
    Malformed,
    /// Filesystem or socket failure.
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// Who owns `SingletonLock`, if anyone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LockOwner {
    /// No lock.
    Free,
    /// A live process on this host (possibly this one).
    Live {
        /// The pid.
        pid: u32,
    },
    /// The lock names a pid on this host that no longer runs.
    Stale {
        /// The dead pid.
        pid: u32,
    },
    /// The lock names another host.
    OtherHost {
        /// The host.
        host: String,
        /// Its pid.
        pid: u32,
    },
    /// The lock exists but is not `<host>-<pid>`.
    Unreadable,
}

/// The facts the protocol needs about this process and host (injected for tests).
pub trait HostProbe: Send + Sync {
    /// `gethostname(2)`.
    fn hostname(&self) -> String;
    /// This process's pid.
    fn pid(&self) -> u32;
    /// Whether `pid` names a running process on this host.
    fn is_alive(&self, pid: u32) -> bool;
}

/// The real host.
#[derive(Debug, Clone, Copy, Default)]
pub struct RealHost;

impl HostProbe for RealHost {
    fn hostname(&self) -> String {
        rustix::system::uname().nodename().to_string_lossy().into_owned()
    }
    fn pid(&self) -> u32 {
        std::process::id()
    }
    fn is_alive(&self, pid: u32) -> bool {
        let Some(pid) = i32::try_from(pid).ok().and_then(rustix::process::Pid::from_raw) else {
            return false;
        };
        match rustix::process::test_kill_process(pid) {
            Ok(()) => true,
            Err(e) => e != rustix::io::Errno::SRCH,
        }
    }
}

/// Parse `<hostname>-<pid>`.
pub fn parse_lock(content: &str) -> Option<(String, u32)> {
    let (host, pid) = content.rsplit_once('-')?;
    if host.is_empty() {
        return None;
    }
    Some((host.to_owned(), pid.parse().ok()?))
}

/// Read and interpret `SingletonLock` in `user_data`.
pub fn probe(user_data: &Path, host: &dyn HostProbe) -> io::Result<LockOwner> {
    let target = match fs::read_link(user_data.join(LOCK_NAME)) {
        Ok(target) => target,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(LockOwner::Free),
        Err(e) if e.raw_os_error() == Some(rustix::io::Errno::INVAL.raw_os_error()) => {
            return Ok(LockOwner::Unreadable);
        }
        Err(e) => return Err(e),
    };
    let Some((name, pid)) = parse_lock(&target.to_string_lossy()) else {
        return Ok(LockOwner::Unreadable);
    };
    if name != host.hostname() {
        return Ok(LockOwner::OtherHost { host: name, pid });
    }
    Ok(if host.is_alive(pid) { LockOwner::Live { pid } } else { LockOwner::Stale { pid } })
}

/// Encode a start message (no additional data, as Aiden sends).
pub fn encode_start(cwd: &str, argv: &[String]) -> Vec<u8> {
    let mut out = format!("{START_TOKEN}\0{cwd}\0{}", argv.len());
    for arg in argv {
        out.push('\0');
        out.push_str(arg);
    }
    out.into_bytes()
}

/// A parsed start message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecondInstance {
    /// The launching process's working directory.
    pub cwd: String,
    /// Its argv.
    pub argv: Vec<String>,
    /// Electron's structured-clone additional data, when sent.
    pub additional_data: Option<Vec<u8>>,
}

struct Tokens<'a> {
    rest: Option<&'a [u8]>,
}

impl<'a> Tokens<'a> {
    fn next(&mut self) -> Option<&'a [u8]> {
        let rest = self.rest?;
        match rest.iter().position(|b| *b == 0) {
            Some(i) => {
                self.rest = Some(&rest[i + 1..]);
                Some(&rest[..i])
            }
            None => {
                self.rest = None;
                Some(rest)
            }
        }
    }

    fn number(&mut self) -> Result<usize, SingletonError> {
        let token = self.next().ok_or(SingletonError::Malformed)?;
        std::str::from_utf8(token).ok().and_then(|s| s.parse().ok()).ok_or(SingletonError::Malformed)
    }
}

/// Parse a start message (Chromium's `SocketReader` plus Electron's additional-data suffix).
pub fn parse_start(bytes: &[u8]) -> Result<SecondInstance, SingletonError> {
    let mut tokens = Tokens { rest: Some(bytes) };
    if tokens.next() != Some(START_TOKEN.as_bytes()) {
        return Err(SingletonError::Malformed);
    }
    let cwd = String::from_utf8_lossy(tokens.next().ok_or(SingletonError::Malformed)?).into_owned();
    let argc = tokens.number()?;
    let mut argv = Vec::with_capacity(argc.min(256));
    for _ in 0..argc {
        argv.push(String::from_utf8_lossy(tokens.next().ok_or(SingletonError::Malformed)?).into_owned());
    }
    let additional_data = match tokens.rest {
        None | Some([]) => None,
        Some(_) => {
            let size = tokens.number()?;
            let data = tokens.rest.unwrap_or_default();
            if data.len() < size {
                return Err(SingletonError::Malformed);
            }
            Some(data[..size].to_vec())
        }
    };
    Ok(SecondInstance { cwd, argv, additional_data })
}

fn read_cookie(path: &Path) -> Option<String> {
    fs::read_link(path).ok().map(|p| p.to_string_lossy().into_owned())
}

/// Ask the running holder to come forward: connect, send the start message, half-close and
/// wait up to `timeout` for `ACK`. On success the caller exits with status 0, as a second
/// Electron launch does.
pub fn activate(user_data: &Path, cwd: &str, argv: &[String], timeout: Duration) -> Result<(), SingletonError> {
    let socket_link = user_data.join(SOCKET_NAME);
    let socket_path = fs::read_link(&socket_link)?;
    let profile_cookie = read_cookie(&user_data.join(COOKIE_NAME));
    let socket_cookie = socket_path.parent().and_then(|dir| read_cookie(&dir.join(COOKIE_NAME)));
    if profile_cookie.is_none() || profile_cookie != socket_cookie {
        return Err(SingletonError::StaleSocket);
    }
    let mut stream = UnixStream::connect(&socket_path)?;
    stream.set_write_timeout(Some(timeout))?;
    stream.set_read_timeout(Some(timeout))?;
    stream.write_all(&encode_start(cwd, argv))?;
    stream.shutdown(Shutdown::Write)?;
    let mut reply = Vec::new();
    match stream.take(16).read_to_end(&mut reply) {
        Ok(_) => {}
        Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {
            return Err(SingletonError::NoAck);
        }
        Err(e) => return Err(e.into()),
    }
    if reply.starts_with(ACK) { Ok(()) } else { Err(SingletonError::NoAck) }
}

/// Called on the listener thread for every valid start message, after `ACK` is sent.
pub type OnSecondInstance = Arc<dyn Fn(SecondInstance) + Send + Sync>;

/// Options for [`claim`].
pub struct ClaimOptions<'a> {
    /// `$TMPDIR` (from the app's `EnvSnapshot`), where the socket folder is made.
    pub temp_dir: &'a Path,
    /// Host facts.
    pub host: &'a dyn HostProbe,
    /// Randomness for the socket folder name and the cookie.
    pub ids: &'a dyn IdSource,
    /// Bring the window forward.
    pub on_second_instance: OnSecondInstance,
}

/// A held profile singleton. Call [`SingletonClaim::release`] on quit after the last flush.
pub struct SingletonClaim {
    user_data: PathBuf,
    lock_content: String,
    socket_dir: PathBuf,
    socket_path: PathBuf,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for SingletonClaim {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SingletonClaim").field("lock", &self.lock_content).field("socket", &self.socket_path).finish()
    }
}

fn cookie_from(ids: &dyn IdSource) -> String {
    let hex: String = ids.uuid().chars().filter(char::is_ascii_hexdigit).take(16).collect();
    u64::from_str_radix(&hex, 16).unwrap_or(1).max(1).to_string()
}

fn scoped_dir_name(ids: &dyn IdSource) -> String {
    let tail: String = ids.uuid().chars().filter(char::is_ascii_alphanumeric).take(6).collect();
    format!("scoped_dir{tail}")
}

/// Claim the profile the way Chromium does. Fails with [`SingletonError::Held`] when a live
/// process on this host holds it (call [`activate`] then), [`SingletonError::OtherHost`] when
/// another computer does. A stale lock from a dead pid on this host is replaced.
pub fn claim(user_data: &Path, options: ClaimOptions<'_>) -> Result<SingletonClaim, SingletonError> {
    match probe(user_data, options.host)? {
        LockOwner::Live { pid } => return Err(SingletonError::Held { pid }),
        LockOwner::OtherHost { host, .. } => return Err(SingletonError::OtherHost { host }),
        LockOwner::Stale { .. } | LockOwner::Unreadable => {
            for name in [LOCK_NAME, COOKIE_NAME, SOCKET_NAME] {
                fs::remove_file(user_data.join(name)).ok();
            }
        }
        LockOwner::Free => {
            // A crash can leave the cookie and socket links without the lock.
            for name in [COOKIE_NAME, SOCKET_NAME] {
                fs::remove_file(user_data.join(name)).ok();
            }
        }
    }
    let socket_dir = options.temp_dir.join(scoped_dir_name(options.ids));
    fs::DirBuilder::new().mode(0o700).create(&socket_dir)?;
    let cleanup_dir = |e: SingletonError| {
        fs::remove_dir_all(&socket_dir).ok();
        e
    };
    let cookie = cookie_from(options.ids);
    let socket_path = socket_dir.join(SOCKET_NAME);
    std::os::unix::fs::symlink(&cookie, socket_dir.join(COOKIE_NAME)).map_err(|e| cleanup_dir(e.into()))?;
    let listener = UnixListener::bind(&socket_path).map_err(|e| cleanup_dir(e.into()))?;
    let lock_content = format!("{}-{}", options.host.hostname(), options.host.pid());
    if let Err(e) = std::os::unix::fs::symlink(&lock_content, user_data.join(LOCK_NAME)) {
        drop(listener);
        let raced = e.kind() == io::ErrorKind::AlreadyExists;
        let err = cleanup_dir(e.into());
        if raced && let Ok(LockOwner::Live { pid }) = probe(user_data, options.host) {
            return Err(SingletonError::Held { pid });
        }
        return Err(err);
    }
    let links = std::os::unix::fs::symlink(&cookie, user_data.join(COOKIE_NAME))
        .and_then(|()| std::os::unix::fs::symlink(&socket_path, user_data.join(SOCKET_NAME)));
    if let Err(e) = links {
        for name in [LOCK_NAME, COOKIE_NAME, SOCKET_NAME] {
            fs::remove_file(user_data.join(name)).ok();
        }
        return Err(cleanup_dir(e.into()));
    }
    let stop = Arc::new(AtomicBool::new(false));
    let thread_stop = stop.clone();
    let callback = options.on_second_instance;
    let thread = std::thread::Builder::new()
        .name("aiden-process-singleton".into())
        .spawn(move || serve(&listener, &thread_stop, &callback))?;
    Ok(SingletonClaim {
        user_data: user_data.to_path_buf(),
        lock_content,
        socket_dir,
        socket_path,
        stop,
        thread: Some(thread),
    })
}

fn serve(listener: &UnixListener, stop: &AtomicBool, callback: &OnSecondInstance) {
    for stream in listener.incoming() {
        if stop.load(Ordering::SeqCst) {
            return;
        }
        let Ok(mut stream) = stream else { continue };
        stream.set_read_timeout(Some(READ_TIMEOUT)).ok();
        stream.set_write_timeout(Some(READ_TIMEOUT)).ok();
        let mut message = Vec::new();
        if (&mut stream).take(MAX_MESSAGE_BYTES as u64).read_to_end(&mut message).is_err() {
            continue;
        }
        let Ok(parsed) = parse_start(&message) else { continue };
        stream.write_all(ACK).ok();
        stream.shutdown(Shutdown::Both).ok();
        callback(parsed);
    }
}

impl SingletonClaim {
    /// The `SingletonLock` content this claim wrote.
    pub fn lock_content(&self) -> &str {
        &self.lock_content
    }

    /// The socket a later launch connects to.
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// Stop serving and remove the links, but only if `SingletonLock` still names this claim.
    pub fn release(mut self) -> io::Result<()> {
        self.shutdown()
    }

    fn shutdown(&mut self) -> io::Result<()> {
        let Some(thread) = self.thread.take() else { return Ok(()) };
        self.stop.store(true, Ordering::SeqCst);
        // Wake the blocking accept.
        UnixStream::connect(&self.socket_path).ok();
        thread.join().ok();
        let ours = fs::read_link(self.user_data.join(LOCK_NAME))
            .is_ok_and(|target| target.to_string_lossy() == self.lock_content);
        if ours {
            for name in [LOCK_NAME, COOKIE_NAME, SOCKET_NAME] {
                fs::remove_file(self.user_data.join(name)).ok();
            }
        }
        fs::remove_dir_all(&self.socket_dir)
    }
}

impl Drop for SingletonClaim {
    fn drop(&mut self) {
        self.shutdown().ok();
    }
}

/// Watches `SingletonLock` for changes; the caller polls on its own schedule (for example on
/// window focus or a timer driven by its clock).
#[derive(Debug)]
pub struct SingletonLockWatch {
    user_data: PathBuf,
    last: Option<LockOwner>,
}

impl SingletonLockWatch {
    /// Watch `user_data`.
    pub fn new(user_data: &Path) -> Self {
        Self { user_data: user_data.to_path_buf(), last: None }
    }

    /// Re-read the lock; `Some` when the owner changed since the previous poll (the first poll
    /// always reports).
    pub fn poll(&mut self, host: &dyn HostProbe) -> io::Result<Option<LockOwner>> {
        let now = probe(&self.user_data, host)?;
        if self.last.as_ref() == Some(&now) {
            return Ok(None);
        }
        self.last = Some(now.clone());
        Ok(Some(now))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::mpsc;

    use aiden_core::SequentialIds;

    use super::*;

    struct FakeHost {
        name: &'static str,
        pid: u32,
        alive: Mutex<Vec<u32>>,
    }

    impl HostProbe for FakeHost {
        fn hostname(&self) -> String {
            self.name.to_owned()
        }
        fn pid(&self) -> u32 {
            self.pid
        }
        fn is_alive(&self, pid: u32) -> bool {
            self.alive.lock().unwrap().contains(&pid)
        }
    }

    fn host(pid: u32, alive: &[u32]) -> FakeHost {
        FakeHost { name: "Studio-2.local", pid, alive: Mutex::new(alive.to_vec()) }
    }

    #[test]
    fn the_start_frame_matches_what_electron_sends_and_accepts() {
        // Recorded from Electron 43.8.4 (requestSingleInstanceLock() without data).
        let frame = b"START\0/tmp\x002\0aiden-desktop\0--flag";
        assert_eq!(encode_start("/tmp", &["aiden-desktop".into(), "--flag".into()]), frame.to_vec());
        let parsed = parse_start(frame).unwrap();
        assert_eq!(parsed.cwd, "/tmp");
        assert_eq!(parsed.argv, ["aiden-desktop", "--flag"]);
        assert_eq!(parsed.additional_data, None);
        // With additional data {probe:"hello-rust"}: `\0<size>\0<structured clone>`.
        let clone: &[u8] = b"\xff\x13\xff\x10o\"\x05probe\"\x0ahello-rust{\x01";
        let mut with_data = frame.to_vec();
        with_data.extend_from_slice(format!("\0{}\0", clone.len()).as_bytes());
        with_data.extend_from_slice(clone);
        assert_eq!(parse_start(&with_data).unwrap().additional_data.as_deref(), Some(clone));
        assert!(parse_start(b"STOP\0/tmp\x000").is_err());
        assert!(parse_start(b"START\0/tmp\x003\0a").is_err());
    }

    #[test]
    fn lock_content_splits_at_the_last_dash() {
        assert_eq!(parse_lock("Studio-2.local-4242"), Some(("Studio-2.local".into(), 4242)));
        assert_eq!(parse_lock("nohost"), None);
        assert_eq!(parse_lock("-12"), None);
    }

    #[test]
    fn a_second_launch_reaches_the_holder_which_acks_and_comes_forward() {
        let user_data = tempfile::tempdir().unwrap();
        // macOS `TMPDIR` can push Unix socket paths over `SUN_LEN` (104 bytes).
        let temp = tempfile::tempdir_in("/tmp").unwrap();
        let holder = host(100, &[100]);
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let ids = SequentialIds::new(7, 1);
        let claim = claim(
            user_data.path(),
            ClaimOptions {
                temp_dir: temp.path(),
                host: &holder,
                ids: &ids,
                on_second_instance: Arc::new(move |m| {
                    tx.lock().unwrap().send(m).ok();
                }),
            },
        )
        .unwrap();
        assert_eq!(fs::read_link(user_data.path().join(LOCK_NAME)).unwrap(), Path::new("Studio-2.local-100"));
        let cookie = fs::read_link(user_data.path().join(COOKIE_NAME)).unwrap();
        assert_eq!(fs::read_link(claim.socket_path().parent().unwrap().join(COOKIE_NAME)).unwrap(), cookie);

        let second = host(200, &[100, 200]);
        assert_eq!(probe(user_data.path(), &second).unwrap(), LockOwner::Live { pid: 100 });
        let ids2 = SequentialIds::new(8, 1);
        let refused = super::claim(
            user_data.path(),
            ClaimOptions { temp_dir: temp.path(), host: &second, ids: &ids2, on_second_instance: Arc::new(|_| {}) },
        );
        assert!(matches!(refused, Err(SingletonError::Held { pid: 100 })));
        activate(user_data.path(), "/work", &["aiden".into(), "--open".into()], Duration::from_secs(5)).unwrap();
        let message = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(message.cwd, "/work");
        assert_eq!(message.argv, ["aiden", "--open"]);

        claim.release().unwrap();
        assert_eq!(probe(user_data.path(), &second).unwrap(), LockOwner::Free);
        assert!(fs::symlink_metadata(user_data.path().join(SOCKET_NAME)).is_err());
    }

    #[test]
    fn a_dead_holders_lock_is_taken_over_and_another_hosts_is_refused() {
        let user_data = tempfile::tempdir().unwrap();
        let temp = tempfile::tempdir_in("/tmp").unwrap();
        std::os::unix::fs::symlink("Studio-2.local-99", user_data.path().join(LOCK_NAME)).unwrap();
        std::os::unix::fs::symlink("123", user_data.path().join(COOKIE_NAME)).unwrap();
        let me = host(300, &[300]);
        assert_eq!(probe(user_data.path(), &me).unwrap(), LockOwner::Stale { pid: 99 });
        let ids = SequentialIds::new(9, 1);
        let claim = super::claim(
            user_data.path(),
            ClaimOptions { temp_dir: temp.path(), host: &me, ids: &ids, on_second_instance: Arc::new(|_| {}) },
        )
        .unwrap();
        assert_eq!(claim.lock_content(), "Studio-2.local-300");
        // Someone else took the lock meanwhile: release leaves their links alone.
        fs::remove_file(user_data.path().join(LOCK_NAME)).unwrap();
        std::os::unix::fs::symlink("Other.local-5", user_data.path().join(LOCK_NAME)).unwrap();
        claim.release().unwrap();
        assert!(fs::read_link(user_data.path().join(COOKIE_NAME)).is_ok());
        let refused = super::claim(
            user_data.path(),
            ClaimOptions { temp_dir: temp.path(), host: &me, ids: &ids, on_second_instance: Arc::new(|_| {}) },
        );
        assert!(matches!(refused, Err(SingletonError::OtherHost { ref host }) if host == "Other.local"));
    }

    #[test]
    fn the_lock_watch_reports_only_changes() {
        let user_data = tempfile::tempdir().unwrap();
        let me = host(1, &[1, 2]);
        let mut watch = SingletonLockWatch::new(user_data.path());
        assert_eq!(watch.poll(&me).unwrap(), Some(LockOwner::Free));
        assert_eq!(watch.poll(&me).unwrap(), None);
        std::os::unix::fs::symlink("Studio-2.local-2", user_data.path().join(LOCK_NAME)).unwrap();
        assert_eq!(watch.poll(&me).unwrap(), Some(LockOwner::Live { pid: 2 }));
        me.alive.lock().unwrap().retain(|p| *p != 2);
        assert_eq!(watch.poll(&me).unwrap(), Some(LockOwner::Stale { pid: 2 }));
    }

    #[test]
    fn real_host_reports_this_process_alive() {
        assert!(RealHost.is_alive(RealHost.pid()));
        assert!(!RealHost.hostname().is_empty());
    }
}
