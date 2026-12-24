//! Desktop ProcessSingleton startup & interop e2e tests (`docs/electron-cutover.md` §2 & §7 gate 3).
//!
//! Covers:
//! - fresh claim + orderly release of `SingletonLock`/`SingletonCookie`/`SingletonSocket` + `ProfileLease`
//! - second launch activating a live Rust or Electron holder (`START` + `SHUT_WR` -> `ACK`) and exiting cleanly without touching profile files
//! - early second-launch buffering before `attach_app_handle`
//! - stale/dead-PID and unreadable lock recovery
//! - reused-PID crash recovery (alive PID, dead/missing socket, free `ProfileLease`)
//! - live hostname-change activation + local-filesystem stale hostname-change recovery vs network-filesystem refusal
//! - fail-closed on hung/unresponsive owner (`NoAck`)
//! - running `aiden-server` protection (`ProfileLease` checked before `SingletonLock` so server never drains)
//! - post-exit update relaunch ordering (`DesktopProfileLock::release` before `PostExitUpdateSlot::run_after_lease_release`)

use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

mod deep_link;

use aiden_core::{EnvSnapshot, SequentialIds};
use aiden_desktop::PostExitUpdateSlot;
use aiden_desktop::launch::test_profile;
use aiden_desktop::singleton::{AcquireOptions, StartupOutcome, acquire_for_launch, acquire_or_activate};
use aiden_json::Value;
use aiden_profile::ProfileLease;
use aiden_profile::singleton::{
    COOKIE_NAME, ClaimOptions, HostProbe, LOCK_NAME, LockOwner, SOCKET_NAME, SingletonLockWatch, claim, probe,
};

struct FakeHost {
    name: String,
    pid: u32,
    alive: Vec<u32>,
    local_fs: bool,
    executables: HashMap<u32, PathBuf>,
}

impl FakeHost {
    fn new(name: &str, pid: u32, alive: &[u32], local_fs: bool) -> Self {
        Self { name: name.to_owned(), pid, alive: alive.to_vec(), local_fs, executables: HashMap::new() }
    }

    fn with_exe(mut self, pid: u32, path: impl Into<PathBuf>) -> Self {
        self.executables.insert(pid, path.into());
        self
    }
}

impl HostProbe for FakeHost {
    fn hostname(&self) -> String {
        self.name.clone()
    }
    fn pid(&self) -> u32 {
        self.pid
    }
    fn is_alive(&self, pid: u32) -> bool {
        self.alive.contains(&pid)
    }
    fn is_local_filesystem(&self, _user_data: &Path) -> bool {
        self.local_fs
    }
    fn process_executable(&self, pid: u32) -> Option<PathBuf> {
        self.executables.get(&pid).cloned()
    }
}

fn noop_wait(_: Duration) {}

fn opts<'a>(
    cwd: &'a str,
    argv: &'a [String],
    temp_dir: &'a Path,
    host: &'a dyn HostProbe,
    ids: &'a dyn aiden_core::IdSource,
) -> AcquireOptions<'a> {
    AcquireOptions {
        cwd,
        argv,
        temp_dir,
        host,
        ids,
        activate_timeout: Duration::from_millis(500),
        race_attempts: 2,
        race_backoff: Duration::from_millis(5),
        wait: &noop_wait,
    }
}

#[test]
fn e2e_second_rust_launch_activates_owner_and_orderly_release_cleans_links() {
    let root = tempfile::tempdir().unwrap();
    let temp = tempfile::tempdir_in("/tmp").unwrap();
    let paths = test_profile(root.path());
    let argv1 = vec!["aiden-desktop".to_owned()];
    let argv2 = vec!["aiden-desktop".to_owned(), "--focus".to_owned()];

    let host1 = FakeHost::new("Studio.local", 1001, &[1001, 1002], true);
    let ids1 = SequentialIds::new(10, 1);
    let owner = match acquire_or_activate(&paths, opts("/first", &argv1, temp.path(), &host1, &ids1)).unwrap() {
        StartupOutcome::Owned(lock) => lock,
        StartupOutcome::Activated => panic!("first launch must own the profile"),
    };
    let socket_dir = owner.socket_path().unwrap().parent().unwrap().to_path_buf();
    assert_eq!(owner.lock_content(), Some("Studio.local-1001"));
    assert_eq!(probe(&paths.user_data, &host1).unwrap(), LockOwner::Live { pid: 1001 });
    assert!(paths.user_data.join(aiden_profile::LEASE_FILE).exists());

    // Attach a bring-to-front spy (simulating Rune AppHandle::unhide_app + open + wake).
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    owner.activation().attach_callback(Arc::new(move |msg| {
        tx.lock().unwrap().send(msg.clone()).ok();
    }));

    // Second launch finds the live owner, sends START+SHUT_WR, receives ACK, and exits cleanly.
    let host2 = FakeHost::new("Studio.local", 1002, &[1001, 1002], true);
    let ids2 = SequentialIds::new(20, 1);
    let second = acquire_or_activate(&paths, opts("/second", &argv2, temp.path(), &host2, &ids2)).unwrap();
    assert!(matches!(second, StartupOutcome::Activated), "second launch must activate existing owner");

    let delivered = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(delivered.cwd, "/second");
    assert_eq!(delivered.argv, argv2);
    assert_eq!(owner.activation().received().len(), 1);

    // Orderly release removes SingletonLock/Cookie/Socket, scoped socket dir, and flock lease.
    owner.release();
    assert_eq!(probe(&paths.user_data, &host2).unwrap(), LockOwner::Free);
    assert!(fs::symlink_metadata(paths.user_data.join(COOKIE_NAME)).is_err());
    assert!(fs::symlink_metadata(paths.user_data.join(SOCKET_NAME)).is_err());
    assert!(!socket_dir.exists(), "scoped socket directory must be cleaned up on orderly exit");

    // A fresh launch after release succeeds cleanly.
    let third = acquire_or_activate(&paths, opts("/third", &argv1, temp.path(), &host2, &ids2)).unwrap();
    let StartupOutcome::Owned(third_lock) = third else {
        panic!("launch after orderly release must own the profile");
    };
    assert_eq!(third_lock.lock_content(), Some("Studio.local-1002"));
    third_lock.release();
}

#[test]
fn e2e_rust_launch_activates_existing_electron_holder_without_touching_profile_files() {
    let root = tempfile::tempdir().unwrap();
    let temp = tempfile::tempdir_in("/tmp").unwrap();
    let paths = test_profile(root.path());
    fs::create_dir_all(&paths.user_data).unwrap();

    // Simulate Electron holding Chromium's ProcessSingleton (no aiden-rust.lock, no config_dir).
    let electron_host = FakeHost::new("Studio.local", 2001, &[2001, 2002], true);
    let electron_ids = SequentialIds::new(30, 1);
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let electron_claim = claim(
        &paths.user_data,
        ClaimOptions {
            temp_dir: temp.path(),
            host: &electron_host,
            ids: &electron_ids,
            on_second_instance: Arc::new(move |msg| {
                tx.lock().unwrap().send(msg).ok();
            }),
        },
    )
    .unwrap();

    let rust_host = FakeHost::new("Studio.local", 2002, &[2001, 2002], true);
    let rust_ids = SequentialIds::new(31, 1);
    let argv = vec!["aiden-desktop".to_owned(), "--from-rust".to_owned()];
    let outcome = acquire_or_activate(&paths, opts("/workspace", &argv, temp.path(), &rust_host, &rust_ids)).unwrap();
    assert!(matches!(outcome, StartupOutcome::Activated));

    let msg = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(msg.cwd, "/workspace");
    assert_eq!(msg.argv, argv);
    // Rust must not have created aiden-rust.lock or bootstrapped config_dir/home when activating Electron.
    assert!(!paths.user_data.join(aiden_profile::LEASE_FILE).exists());
    assert!(!paths.config_dir.exists());
    assert!(!paths.home.exists());

    electron_claim.release().unwrap();
}

#[test]
fn e2e_crashed_owner_dead_pid_and_reused_pid_recover_cleanly() {
    let root = tempfile::tempdir().unwrap();
    let temp = tempfile::tempdir_in("/tmp").unwrap();
    let paths = test_profile(root.path());
    fs::create_dir_all(&paths.user_data).unwrap();
    let argv = vec!["aiden-desktop".to_owned()];

    // Case 1: Dead PID (Stale).
    std::os::unix::fs::symlink("Studio.local-9001", paths.user_data.join(LOCK_NAME)).unwrap();
    std::os::unix::fs::symlink("12345", paths.user_data.join(COOKIE_NAME)).unwrap();
    let host = FakeHost::new("Studio.local", 9002, &[9002], true);
    let ids = SequentialIds::new(40, 1);
    let StartupOutcome::Owned(lock) =
        acquire_or_activate(&paths, opts("/tmp", &argv, temp.path(), &host, &ids)).unwrap()
    else {
        panic!("stale dead-pid lock must be recovered");
    };
    assert_eq!(lock.lock_content(), Some("Studio.local-9002"));
    lock.release();

    // Case 2: Crashed owner whose PID (9001) was reused by an unrelated running program,
    // leaving an orphan socket file with no listener (ECONNREFUSED) or missing socket.
    let dead_dir = temp.path().join("scoped_dirdead01");
    fs::create_dir_all(&dead_dir).unwrap();
    let dead_socket = dead_dir.join(SOCKET_NAME);
    {
        // Bind and immediately drop the listener so the socket inode exists but refuses connections.
        let _listener = UnixListener::bind(&dead_socket).unwrap();
    }
    std::os::unix::fs::symlink("77777", dead_dir.join(COOKIE_NAME)).unwrap();
    std::os::unix::fs::symlink("Studio.local-9001", paths.user_data.join(LOCK_NAME)).unwrap();
    std::os::unix::fs::symlink("77777", paths.user_data.join(COOKIE_NAME)).unwrap();
    std::os::unix::fs::symlink(&dead_socket, paths.user_data.join(SOCKET_NAME)).unwrap();

    // PID 9001 is alive (reused by an unrelated program), so probe sees Live { pid: 9001 },
    // connect returns ECONNREFUSED, executable is positively unrelated, and ProfileLease is free ->
    // safe stale takeover.
    let reused_host = FakeHost::new("Studio.local", 9003, &[9001, 9003], true).with_exe(9001, "/usr/bin/ssh-agent");
    let ids2 = SequentialIds::new(41, 1);
    let StartupOutcome::Owned(recovered) =
        acquire_or_activate(&paths, opts("/tmp", &argv, temp.path(), &reused_host, &ids2)).unwrap()
    else {
        panic!("reused-pid stale lock with dead socket must recover instead of locking out startup");
    };
    assert_eq!(recovered.lock_content(), Some("Studio.local-9003"));
    recovered.release();
}

#[test]
fn e2e_live_aiden_or_electron_is_never_stolen_on_missing_socket_refused_connect_or_other_host() {
    let root = tempfile::tempdir().unwrap();
    let temp = tempfile::tempdir_in("/tmp").unwrap();
    let paths = test_profile(root.path());
    fs::create_dir_all(&paths.user_data).unwrap();
    let argv = vec!["aiden-desktop".to_owned()];
    let ids = SequentialIds::new(45, 1);

    // Case A: Live Electron PID whose socket folder & cookie were removed by a temp cleaner.
    let missing_sock = temp.path().join("scoped_dirgone01").join(SOCKET_NAME);
    std::os::unix::fs::symlink("Studio.local-9101", paths.user_data.join(LOCK_NAME)).unwrap();
    std::os::unix::fs::symlink("11111", paths.user_data.join(COOKIE_NAME)).unwrap();
    std::os::unix::fs::symlink(&missing_sock, paths.user_data.join(SOCKET_NAME)).unwrap();

    let electron_live = FakeHost::new("Studio.local", 9102, &[9101, 9102], true)
        .with_exe(9101, "/Applications/Aiden Agent.app/Contents/MacOS/Electron");
    let err = acquire_or_activate(&paths, opts("/tmp", &argv, temp.path(), &electron_live, &ids))
        .err()
        .expect("live Electron with deleted socket dir must never be stolen");
    assert!(err.contains("in use by process 9101"), "unexpected error: {err}");
    assert_eq!(fs::read_link(paths.user_data.join(LOCK_NAME)).unwrap(), Path::new("Studio.local-9101"));

    // Case B: Live uninspectable PID (`process_executable == None`) must fail closed too.
    let unknown_live = FakeHost::new("Studio.local", 9102, &[9101, 9102], true);
    let err = acquire_or_activate(&paths, opts("/tmp", &argv, temp.path(), &unknown_live, &ids))
        .err()
        .expect("live process with unreadable executable must fail closed");
    assert!(err.contains("in use by process 9101"), "unexpected error: {err}");
    assert_eq!(fs::read_link(paths.user_data.join(LOCK_NAME)).unwrap(), Path::new("Studio.local-9101"));

    // Case C: Live Aiden Desktop PID with ECONNREFUSED (e.g. frozen accept queue full).
    let refused_dir = temp.path().join("scoped_dirrefused01");
    fs::create_dir_all(&refused_dir).unwrap();
    let refused_sock = refused_dir.join(SOCKET_NAME);
    {
        let _listener = UnixListener::bind(&refused_sock).unwrap();
    }
    std::os::unix::fs::symlink("22222", refused_dir.join(COOKIE_NAME)).unwrap();
    fs::remove_file(paths.user_data.join(COOKIE_NAME)).unwrap();
    fs::remove_file(paths.user_data.join(SOCKET_NAME)).unwrap();
    std::os::unix::fs::symlink("22222", paths.user_data.join(COOKIE_NAME)).unwrap();
    std::os::unix::fs::symlink(&refused_sock, paths.user_data.join(SOCKET_NAME)).unwrap();

    let aiden_live = FakeHost::new("Studio.local", 9102, &[9101, 9102], true)
        .with_exe(9101, "/Applications/Aiden Agent.app/Contents/MacOS/aiden-desktop");
    let err = acquire_or_activate(&paths, opts("/tmp", &argv, temp.path(), &aiden_live, &ids))
        .err()
        .expect("live Aiden with refused connect must never be stolen");
    assert!(err.contains("in use by process 9101"), "unexpected error: {err}");
    assert_eq!(fs::read_link(paths.user_data.join(LOCK_NAME)).unwrap(), Path::new("Studio.local-9101"));

    // Case D: Live Electron PID whose Mac hostname changed (OtherHost on local filesystem) + dead socket.
    fs::remove_file(paths.user_data.join(LOCK_NAME)).unwrap();
    std::os::unix::fs::symlink("MacBook-Old.local-9101", paths.user_data.join(LOCK_NAME)).unwrap();
    let renamed_live = FakeHost::new("MacBook-New.local", 9102, &[9101, 9102], true)
        .with_exe(9101, "/Applications/Aiden Agent.app/Contents/MacOS/Electron");
    let err = acquire_or_activate(&paths, opts("/tmp", &argv, temp.path(), &renamed_live, &ids))
        .err()
        .expect("live Electron after hostname change must never be stolen");
    assert!(err.contains("in use by process 9101"), "unexpected error: {err}");
    assert_eq!(fs::read_link(paths.user_data.join(LOCK_NAME)).unwrap(), Path::new("MacBook-Old.local-9101"));
}

#[test]
fn e2e_full_accept_queue_on_frozen_live_aiden_or_electron_is_never_stolen() {
    let root = tempfile::tempdir().unwrap();
    let temp = tempfile::tempdir_in("/tmp").unwrap();
    let paths = test_profile(root.path());
    fs::create_dir_all(&paths.user_data).unwrap();
    let argv = vec!["aiden-desktop".to_owned()];

    // Simulate a frozen Electron/Aiden process: socket is bound and listening, never calling
    // accept(). Saturating the listen backlog causes new connects to fail with ECONNREFUSED/EAGAIN
    // or time out awaiting ACK — either way, the live owner's lock must never be deleted.
    let sock_dir = temp.path().join("scoped_dirfull01");
    fs::create_dir_all(&sock_dir).unwrap();
    let sock_path = sock_dir.join(SOCKET_NAME);
    let _frozen_listener = UnixListener::bind(&sock_path).unwrap();
    std::os::unix::fs::symlink("33333", sock_dir.join(COOKIE_NAME)).unwrap();
    std::os::unix::fs::symlink("Studio.local-9301", paths.user_data.join(LOCK_NAME)).unwrap();
    std::os::unix::fs::symlink("33333", paths.user_data.join(COOKIE_NAME)).unwrap();
    std::os::unix::fs::symlink(&sock_path, paths.user_data.join(SOCKET_NAME)).unwrap();

    // Fill the backlog until connect refuses or we hit a bounded cap.
    let mut queued = Vec::new();
    for _ in 0..512 {
        match UnixStream::connect(&sock_path) {
            Ok(stream) => queued.push(stream),
            Err(_) => break,
        }
    }

    let host = FakeHost::new("Studio.local", 9302, &[9301, 9302], true)
        .with_exe(9301, "/Applications/Aiden Agent.app/Contents/MacOS/Electron");
    let ids = SequentialIds::new(47, 1);
    let mut o = opts("/tmp", &argv, temp.path(), &host, &ids);
    o.activate_timeout = Duration::from_millis(120);
    let err =
        acquire_or_activate(&paths, o).err().expect("frozen live Electron with full accept queue must fail closed");
    assert!(err.contains("9301"), "error must report live pid: {err}");
    assert_eq!(
        fs::read_link(paths.user_data.join(LOCK_NAME)).unwrap(),
        Path::new("Studio.local-9301"),
        "frozen owner's SingletonLock must remain untouched"
    );
    drop(queued);
}

#[test]
fn e2e_desktop_lock_release_never_hangs_after_socket_folder_deleted() {
    let root = tempfile::tempdir().unwrap();
    let temp = tempfile::tempdir_in("/tmp").unwrap();
    let paths = test_profile(root.path());
    let argv = vec!["aiden-desktop".to_owned()];
    let host1 = FakeHost::new("Studio.local", 9201, &[9201], true);
    let ids1 = SequentialIds::new(46, 1);

    let StartupOutcome::Owned(lock) =
        acquire_or_activate(&paths, opts("/tmp", &argv, temp.path(), &host1, &ids1)).unwrap()
    else {
        panic!("fresh profile must be owned");
    };
    let socket_dir = lock.socket_path().unwrap().parent().unwrap().to_path_buf();
    fs::remove_dir_all(&socket_dir).unwrap();
    assert!(!socket_dir.exists());

    let (done_tx, done_rx) = mpsc::channel();
    std::thread::spawn(move || {
        lock.release();
        done_tx.send(()).ok();
    });
    done_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("DesktopProfileLock::release must not hang when socket directory was deleted");
    assert_eq!(probe(&paths.user_data, &host1).unwrap(), LockOwner::Free);
    // Flock lease was released too.
    let lease = ProfileLease::acquire(&paths.user_data).expect("ProfileLease must be free after release");
    lease.release().unwrap();
}

#[test]
fn e2e_hostname_change_activates_live_owner_recovers_local_stale_and_refuses_remote_fs() {
    let root = tempfile::tempdir().unwrap();
    let temp = tempfile::tempdir_in("/tmp").unwrap();
    let paths = test_profile(root.path());
    fs::create_dir_all(&paths.user_data).unwrap();
    let argv = vec!["aiden-desktop".to_owned()];

    // Case 1: Live owner whose Mac hostname changed while Aiden remained open -> still activates!
    let old_host = FakeHost::new("MacBook-Old.local", 3001, &[3001, 3002], true);
    let ids1 = SequentialIds::new(50, 1);
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let running = claim(
        &paths.user_data,
        ClaimOptions {
            temp_dir: temp.path(),
            host: &old_host,
            ids: &ids1,
            on_second_instance: Arc::new(move |msg| {
                tx.lock().unwrap().send(msg).ok();
            }),
        },
    )
    .unwrap();
    let renamed_host = FakeHost::new("MacBook-New.local", 3002, &[3001, 3002], true);
    let ids2 = SequentialIds::new(51, 1);
    let activated = acquire_or_activate(&paths, opts("/renamed", &argv, temp.path(), &renamed_host, &ids2)).unwrap();
    assert!(matches!(activated, StartupOutcome::Activated), "live owner after hostname change must be activated");
    assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap().cwd, "/renamed");
    running.release().unwrap();

    // Case 2: Crashed owner + hostname change on a remote/network filesystem -> MUST fail closed.
    std::os::unix::fs::symlink("OtherMac.local-4001", paths.user_data.join(LOCK_NAME)).unwrap();
    std::os::unix::fs::symlink("5555", paths.user_data.join(COOKIE_NAME)).unwrap();
    let remote_fs_host = FakeHost::new("MacBook-New.local", 4002, &[4002], false);
    let err = acquire_or_activate(&paths, opts("/tmp", &argv, temp.path(), &remote_fs_host, &ids2))
        .err()
        .expect("OtherHost lock on a non-local filesystem must be refused");
    assert!(err.contains("OtherMac.local"), "error must name the holding host: {err}");

    // Case 3: Crashed owner + hostname change on a local filesystem -> recovers cleanly.
    let local_fs_host = FakeHost::new("MacBook-New.local", 4002, &[4002], true);
    let StartupOutcome::Owned(recovered) =
        acquire_or_activate(&paths, opts("/tmp", &argv, temp.path(), &local_fs_host, &ids2)).unwrap()
    else {
        panic!("OtherHost stale lock on a local filesystem with dead socket must recover");
    };
    assert_eq!(recovered.lock_content(), Some("MacBook-New.local-4002"));
    recovered.release();
}

#[test]
fn e2e_unresponsive_live_holder_is_never_stolen() {
    let root = tempfile::tempdir().unwrap();
    let temp = tempfile::tempdir_in("/tmp").unwrap();
    let paths = test_profile(root.path());
    fs::create_dir_all(&paths.user_data).unwrap();

    // Create a listening socket that accepts connections and NEVER sends ACK (simulating a hung app).
    let sock_dir = temp.path().join("scoped_dirhung01");
    fs::create_dir_all(&sock_dir).unwrap();
    let sock_path = sock_dir.join(SOCKET_NAME);
    let listener = UnixListener::bind(&sock_path).unwrap();
    std::os::unix::fs::symlink("424242", sock_dir.join(COOKIE_NAME)).unwrap();
    std::os::unix::fs::symlink("Studio.local-5001", paths.user_data.join(LOCK_NAME)).unwrap();
    std::os::unix::fs::symlink("424242", paths.user_data.join(COOKIE_NAME)).unwrap();
    std::os::unix::fs::symlink(&sock_path, paths.user_data.join(SOCKET_NAME)).unwrap();

    let (done_tx, done_rx) = mpsc::channel::<()>();
    let server = std::thread::spawn(move || {
        if let Ok((_stream, _)) = listener.accept() {
            // Keep the accepted stream open without writing ACK until the client times out.
            let _timed_out = done_rx.recv_timeout(Duration::from_secs(5)).is_err();
        }
    });

    let host = FakeHost::new("Studio.local", 5002, &[5001, 5002], true);
    let ids = SequentialIds::new(60, 1);
    let argv = vec!["aiden-desktop".to_owned()];
    let mut o = opts("/tmp", &argv, temp.path(), &host, &ids);
    o.activate_timeout = Duration::from_millis(120);
    let err = acquire_or_activate(&paths, o).err().expect("hung live holder must fail closed");
    assert!(err.contains("5001"), "error must report live pid: {err}");
    assert_eq!(
        fs::read_link(paths.user_data.join(LOCK_NAME)).unwrap(),
        Path::new("Studio.local-5001"),
        "hung holder's SingletonLock must never be removed"
    );

    done_tx.send(()).ok();
    server.join().ok();
}

#[test]
fn e2e_running_aiden_server_is_not_disturbed_when_desktop_fails_lease() {
    let root = tempfile::tempdir().unwrap();
    let temp = tempfile::tempdir_in("/tmp").unwrap();
    let paths = test_profile(root.path());
    fs::create_dir_all(&paths.user_data).unwrap();

    // Simulate `aiden-server`: holds ProfileLease, does NOT create SingletonLock, and watches
    // SingletonLock to drain/exit if a desktop appears.
    let server_lease = ProfileLease::acquire(&paths.user_data).unwrap();
    let server_host = FakeHost::new("Studio.local", 6001, &[6001, 6002], true);
    let mut watch = SingletonLockWatch::new(&paths.user_data);
    assert_eq!(watch.poll(&server_host).unwrap(), Some(LockOwner::Free));

    let desktop_host = FakeHost::new("Studio.local", 6002, &[6001, 6002], true);
    let ids = SequentialIds::new(70, 1);
    let argv = vec!["aiden-desktop".to_owned()];
    let err = acquire_or_activate(&paths, opts("/tmp", &argv, temp.path(), &desktop_host, &ids))
        .err()
        .expect("desktop must fail when aiden-server holds ProfileLease");
    assert!(err.contains("another Aiden process"), "unexpected error: {err}");

    // SingletonLock was never written, so aiden-server's watch sees no change and stays alive.
    assert_eq!(watch.poll(&server_host).unwrap(), None);
    assert!(fs::symlink_metadata(paths.user_data.join(LOCK_NAME)).is_err());

    server_lease.release().unwrap();
}

#[test]
fn e2e_post_exit_update_relaunch_runs_after_singleton_and_lease_release() {
    let root = tempfile::tempdir().unwrap();
    let temp = tempfile::tempdir_in("/tmp").unwrap();
    let paths = test_profile(root.path());
    let argv = vec!["aiden-desktop".to_owned()];

    let host1 = FakeHost::new("Studio.local", 7001, &[7001, 7002], true);
    let ids1 = SequentialIds::new(80, 1);
    let lock = match acquire_or_activate(&paths, opts("/tmp", &argv, temp.path(), &host1, &ids1)).unwrap() {
        StartupOutcome::Owned(lock) => lock,
        StartupOutcome::Activated => panic!("first launch must own profile"),
    };

    let slot = PostExitUpdateSlot::new();
    let relaunched_paths = paths.clone();
    let relaunched_temp = temp.path().to_path_buf();
    let relaunch_owned = Arc::new(Mutex::new(false));
    let relaunch_owned_flag = Arc::clone(&relaunch_owned);
    slot.arm_custom(Box::new(move || {
        let host2 = FakeHost::new("Studio.local", 7002, &[7001, 7002], true);
        let ids2 = SequentialIds::new(81, 1);
        let argv2 = vec!["aiden-desktop".to_owned()];
        let outcome =
            acquire_or_activate(&relaunched_paths, opts("/tmp", &argv2, &relaunched_temp, &host2, &ids2)).unwrap();
        if let StartupOutcome::Owned(new_lock) = outcome {
            *relaunch_owned_flag.lock().unwrap() = true;
            new_lock.release();
        }
    }));

    // Release DesktopProfileLock BEFORE running PostExitUpdateSlot (matching main.rs).
    lock.release();
    assert!(slot.run_after_lease_release());
    assert!(*relaunch_owned.lock().unwrap(), "relaunched updated app must own both ProfileLease and SingletonLock");
}

#[test]
#[ignore = "launches a windowless Electron; run on request"]
fn e2e_real_electron_bidirectional_interop() {
    let probe_script = aiden_testkit::repo_path("rust/tools/ts-fixtures/storage/singleton-probe.mjs");
    let spawn_events = |stdout: std::process::ChildStdout| {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Ok(value) = aiden_json::parse(&line) {
                    tx.send(value).ok();
                }
            }
        });
        rx
    };

    // Direction 1: Rust desktop owns profile -> real Electron second launch activates Rust & exits.
    let root1 = tempfile::tempdir().unwrap();
    let paths1 = test_profile(root1.path());
    let env = EnvSnapshot::from_pairs([("TMPDIR", "/tmp")]);
    let argv1 = vec!["aiden-desktop".to_owned()];
    let owner = match acquire_for_launch(&paths1, &env, "/tmp", &argv1).unwrap() {
        StartupOutcome::Owned(lock) => lock,
        StartupOutcome::Activated => panic!("fresh desktop profile must be owned"),
    };
    let (act_tx, act_rx) = mpsc::channel();
    let act_tx = Mutex::new(act_tx);
    owner.activation().attach_callback(Arc::new(move |msg| {
        act_tx.lock().unwrap().send(msg.clone()).ok();
    }));

    let mut electron_contend = Command::new("node")
        .arg(&probe_script)
        .args(["contend"])
        .arg(&paths1.user_data)
        .arg("-")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let out1 = spawn_events(electron_contend.stdout.take().unwrap());
    let locked1 = out1.recv_timeout(Duration::from_secs(60)).unwrap();
    assert_eq!(locked1.get("gotLock"), Some(&Value::Bool(false)), "{locked1:?}");
    let activated_msg = act_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(activated_msg.argv.iter().any(|arg| arg.starts_with("--user-data-dir=")));
    assert_eq!(activated_msg.additional_data, None);
    electron_contend.wait().unwrap();
    owner.release();
    assert_eq!(probe(&paths1.user_data, &aiden_profile::singleton::RealHost).unwrap(), LockOwner::Free);

    // Direction 2: Real Electron holds profile -> Rust acquire_for_launch activates Electron without touching files.
    let root2 = tempfile::tempdir().unwrap();
    let paths2 = test_profile(root2.path());
    fs::create_dir_all(&paths2.user_data).unwrap();
    let mut electron_hold = Command::new("node")
        .arg(&probe_script)
        .arg("hold")
        .arg(&paths2.user_data)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let out2 = spawn_events(electron_hold.stdout.take().unwrap());
    let locked2 = out2.recv_timeout(Duration::from_secs(60)).unwrap();
    assert_eq!(locked2.get("gotLock"), Some(&Value::Bool(true)), "{locked2:?}");

    let argv2 = vec!["aiden-desktop".to_owned(), "--from-rust-desktop".to_owned()];
    let outcome = acquire_for_launch(&paths2, &env, "/tmp", &argv2).unwrap();
    assert!(matches!(outcome, StartupOutcome::Activated));
    let second = out2.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(second.get("event").and_then(Value::as_str), Some("second-instance"));
    assert_eq!(second.get("workingDirectory").and_then(Value::as_str), Some("/tmp"));
    assert!(!paths2.user_data.join(aiden_profile::LEASE_FILE).exists());
    assert!(!paths2.config_dir.exists());

    drop(electron_hold.stdin.take());
    let status = electron_hold.wait().unwrap();
    assert!(status.success(), "{status:?}");
}
