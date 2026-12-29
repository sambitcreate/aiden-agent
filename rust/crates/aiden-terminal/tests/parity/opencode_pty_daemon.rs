//! rust-only: main #1159 (main/services/opencode-pty-daemon.test.ts), which this branch does not have yet.
//!
//! Main bundles a third-party daemon and tests against a fake one. Aiden's helper is part of this
//! crate, so these run the real `aiden-pty` with real shells, over sockets in private folders.

use std::collections::BTreeMap;
use std::fs;
use std::io::Read as _;
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use aiden_core::{Clock, SystemClock};
use aiden_terminal::VtScreen;
use aiden_terminal::helper::protocol::{
    CreatePty, Envelope, IMPLEMENTATION, PROTOCOL_VERSION, ProcessInfo, REVISION, Request, Response, read_json,
    write_json,
};
use aiden_terminal::helper::{
    Adoption, Config, DetachedSession, HandedSession, HelperError, HelperSession, PtyHelper, Sink, Start, Trust,
    verify_binary,
};

use crate::Must;

const HELPER: &str = env!("CARGO_BIN_EXE_aiden-pty");

// --- Harness ---------------------------------------------------------------------------------

fn eventually(what: &str, mut done: impl FnMut() -> bool) {
    let clock = SystemClock::new();
    let deadline = clock.monotonic() + Duration::from_secs(20);
    while !done() {
        assert!(clock.monotonic() < deadline, "timed out waiting for {what}");
        std::thread::park_timeout(Duration::from_millis(10));
    }
}

/// One app's window onto a shell, as `LocalPty` keeps it.
#[derive(Default)]
struct Seen {
    pid: Option<u32>,
    screen: Option<VtScreen>,
    missed: Vec<u8>,
    restored: u32,
    exited: bool,
    failed: Option<HelperError>,
    lost: Option<HelperError>,
    /// Called as the shell starts, before the window is attached to it.
    on_start: Option<Box<dyn FnOnce() + Send>>,
}

#[derive(Clone, Default)]
struct Window(Arc<Mutex<Seen>>);

impl Window {
    fn seen(&self) -> MutexGuard<'_, Seen> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn text(&self) -> String {
        self.seen().screen.as_ref().map(VtScreen::visible_text).unwrap_or_default()
    }

    fn wait_for(&self, text: &str) {
        eventually(&format!("{text:?} on screen"), || {
            assert_eq!(self.seen().failed, None);
            self.text().contains(text)
        });
    }

    fn pid(&self) -> u32 {
        eventually("the shell to start", || self.seen().pid.is_some());
        self.seen().pid.must()
    }
}

impl Sink for Window {
    fn started(&mut self, process: &ProcessInfo) {
        let mut seen = self.seen();
        seen.pid = process.pid;
        if let Some(on_start) = seen.on_start.take() {
            on_start();
        }
        let pty = process.pty.as_ref().must();
        seen.screen.get_or_insert_with(|| VtScreen::new(pty.cols, pty.rows));
    }

    fn restore(&mut self, checkpoint: &[u8], cols: u16, rows: u16) {
        let mut screen = VtScreen::new(cols, rows);
        screen.write_bytes(checkpoint, 0);
        let mut seen = self.seen();
        seen.screen = Some(screen);
        seen.restored += 1;
    }

    fn missed(&mut self, bytes: &[u8]) {
        self.seen().missed.extend_from_slice(bytes);
    }

    fn output(&mut self, bytes: &[u8], _answer: bool) {
        self.seen().screen.as_mut().must().write_bytes(bytes, 0);
    }

    fn exited(&mut self) {
        self.seen().exited = true;
    }

    fn failed(&mut self, error: &HelperError) {
        self.seen().failed = Some(error.clone());
    }

    fn lost(&mut self, error: &HelperError) -> bool {
        self.seen().lost = Some(error.clone());
        true
    }
}

struct Profile {
    _temp: tempfile::TempDir,
    user_data: PathBuf,
}

impl Profile {
    /// In the system's temporary folder, whose path is too long for a socket on macOS.
    fn new() -> Self {
        let temp = tempfile::tempdir().must();
        Self { user_data: temp.path().to_owned(), _temp: temp }
    }

    /// Short enough that the socket sits beside the registration.
    fn short() -> Self {
        let temp = tempfile::Builder::new().prefix("apt").tempdir_in("/tmp").must();
        Self { user_data: temp.path().to_owned(), _temp: temp }
    }

    fn config(&self) -> Config {
        Config::new(&self.user_data, PathBuf::from(HELPER), Trust::Development)
    }

    fn app(&self) -> Arc<PtyHelper> {
        self.app_with(Duration::from_secs(120))
    }

    fn app_with(&self, handoff_ttl: Duration) -> Arc<PtyHelper> {
        let config = Config { handoff_ttl, ..self.config() };
        Arc::new(PtyHelper::new(config, Arc::new(SystemClock::new())))
    }

    fn root(&self) -> PathBuf {
        self.config().root
    }

    fn handoff(&self) -> PathBuf {
        self.root().join("handoff.json")
    }

    /// The one running helper's folder.
    fn helper_folder(&self) -> PathBuf {
        let folders: Vec<PathBuf> =
            fs::read_dir(self.root()).must().flatten().map(|entry| entry.path()).filter(|path| path.is_dir()).collect();
        assert_eq!(folders.len(), 1, "one helper: {folders:?}");
        folders[0].clone()
    }

    fn registration(&self) -> serde_json::Value {
        serde_json::from_slice(&fs::read(self.helper_folder().join("service.json")).must()).must()
    }

    fn helper_pid(&self) -> u32 {
        u32::try_from(self.registration()["pid"].as_u64().must()).must()
    }

    fn is_empty(&self) -> bool {
        fs::read_dir(self.root()).is_ok_and(|mut entries| entries.next().is_none())
    }
}

fn shell_in(folder: &Path, workspace: &str) -> CreatePty {
    let startup = folder.join("startup.sh");
    fs::write(&startup, "PS1='ready> '\n").must();
    CreatePty {
        program: "/bin/sh".to_owned(),
        args: vec!["-i".to_owned()],
        cwd: folder.to_string_lossy().into_owned(),
        env: BTreeMap::from([
            ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
            ("TERM".to_owned(), "xterm-256color".to_owned()),
            ("ENV".to_owned(), startup.to_string_lossy().into_owned()),
        ]),
        group_id: workspace.to_owned(),
        title: "Terminal".to_owned(),
        cols: 80,
        rows: 24,
        seed_base64: None,
    }
}

fn open(helper: &Arc<PtyHelper>, start: Start) -> (HelperSession, Window) {
    open_in(Window::default(), helper, start)
}

fn open_in(window: Window, helper: &Arc<PtyHelper>, start: Start) -> (HelperSession, Window) {
    let session = HelperSession::open(Arc::clone(helper), start, Some((80, 24)), Box::new(window.clone())).must();
    (session, window)
}

fn open_shell(profile: &Profile, helper: &Arc<PtyHelper>) -> (HelperSession, Window) {
    let (session, window) = open(helper, Start::Create(shell_in(&profile.user_data, "ws")));
    window.wait_for("ready>");
    (session, window)
}

fn attach(helper: &Arc<PtyHelper>, handed: &HandedSession) -> (HelperSession, Window) {
    open(helper, Start::Resume(DetachedSession::handed(Arc::clone(helper), handed.clone())))
}

fn is_running(pid: u32) -> bool {
    let output = Command::new("/bin/ps").args(["-o", "stat=", "-p", &pid.to_string()]).output().must();
    let state = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    !state.is_empty() && !state.starts_with('Z')
}

fn send_signal(signal: &str, pid: u32) {
    assert!(Command::new("/bin/kill").args([signal, &pid.to_string()]).status().must().success());
}

/// Quits for an update: the shells are handed over, and the app's connections close.
fn restart(helper: &Arc<PtyHelper>, session: HelperSession) -> HandedSession {
    let handed = session.detach(true).settle().must();
    assert!(helper.prepare_handoff(vec![handed.clone()], Duration::from_secs(5)).must());
    helper.release();
    handed
}

fn adopted(helper: &PtyHelper) -> Vec<HandedSession> {
    match helper.adopt() {
        Adoption::Adopted(sessions) => sessions,
        other => panic!("expected the shells back, got {other:?}"),
    }
}

// --- Restart ---------------------------------------------------------------------------------

/// rust-only: main #1159 "protocol-faithful daemon keeps a live HTTP server alive across restart handoff and streams replay + live frames (runs in CI without vendored binary)"
#[test]
fn a_shell_and_its_job_live_through_an_app_restart() {
    let profile = Profile::new();
    let first = profile.app();
    let (session, window) = open_shell(&profile, &first);
    let pid = window.pid();
    session.write(b"KEPT=yes; printf '\\033[31mred\\033[0m\\n'\r");
    window.wait_for("\nred\n");
    // Prints once the first app is gone, and before the second one looks.
    let (go, printed) = (profile.user_data.join("go"), profile.user_data.join("printed"));
    session.write(
        format!(
            "while [ ! -e '{}' ] && [ -d '{}' ]; do sleep 0.05; done; echo between-$((40+2)); touch '{}'\r",
            go.display(),
            profile.user_data.display(),
            printed.display()
        )
        .as_bytes(),
    );
    window.wait_for("touch");
    let handed = restart(&first, session);
    assert_eq!(fs::metadata(profile.handoff()).unwrap().permissions().mode() & 0o777, 0o600);
    drop(first);
    fs::write(&go, "").unwrap();
    eventually("the job to go on without an app", || printed.exists());

    let second = profile.app();
    let sessions = adopted(&second);
    assert_eq!(sessions, std::slice::from_ref(&handed));
    assert!(!profile.handoff().exists(), "a handoff is used once");
    let (session, window) = attach(&second, &sessions[0]);
    window.wait_for("between-42");
    assert_eq!(window.pid(), pid, "the same shell");
    let red = window.seen().screen.as_ref().unwrap().visible_text().lines().any(|line| line == "red");
    assert!(red, "earlier output is still there: {}", window.text());
    let missed = String::from_utf8_lossy(&window.seen().missed).into_owned();
    assert!(missed.contains("between-42") && !missed.contains("red"), "only new output is saved again: {missed:?}");
    session.write(b"echo kept-$KEPT\r");
    window.wait_for("kept-yes");

    let helper = profile.helper_pid();
    drop(session);
    second.shutdown();
    eventually("the shell to end", || !is_running(pid));
    assert!(!is_running(helper));
    assert!(profile.is_empty(), "nothing is left behind");
}

/// rust-only: main #1159 "expired and malformed handoff descriptors are deleted immediately and ignored"
#[test]
fn a_handoff_that_expired_or_is_not_whole_is_dropped_with_its_shells() {
    type Spoil = fn(&mut serde_json::Value, &Path);
    let spoils: [(&str, Spoil); 5] = [
        ("expired", |value, _| value["expiresAt"] = 1.into()),
        ("other version", |value, _| value["version"] = 2.into()),
        ("wrong ticket", |value, _| value["ticket"] = "guess".into()),
        ("other instance", |value, _| value["instanceId"] = "someone".into()),
        ("outside", |value, outside| value["directory"] = outside.to_string_lossy().into_owned().into()),
    ];
    for (what, spoil) in spoils {
        let profile = Profile::new();
        let first = profile.app();
        let (session, window) = open_shell(&profile, &first);
        let pid = window.pid();
        restart(&first, session);
        let mut value = serde_json::from_slice(&fs::read(profile.handoff()).unwrap()).unwrap();
        spoil(&mut value, &profile.user_data);
        fs::write(profile.handoff(), value.to_string()).unwrap();

        let second = profile.app();
        assert_eq!(second.adopt(), Adoption::Nothing, "{what}");
        assert!(profile.is_empty(), "{what}: the handoff and the helper are gone");
        eventually("the shell to end", || !is_running(pid));
    }

    // Text that is not a handoff at all.
    let profile = Profile::new();
    let helper = profile.app();
    let (session, _) = open_shell(&profile, &helper);
    restart(&helper, session);
    fs::write(profile.handoff(), "{ not json").unwrap();
    assert_eq!(profile.app().adopt(), Adoption::Nothing);
    assert!(profile.is_empty());
}

/// rust-only: main #1159 "transient handoff adoption failure preserves descriptor and daemon so retry succeeds, while expired handoff and stale dirs are reaped"
#[test]
fn an_adoption_that_could_not_connect_can_be_tried_again() {
    let profile = Profile::short();
    let first = profile.app();
    let (session, _) = open_shell(&profile, &first);
    restart(&first, session);
    // A helper folder nothing runs in any more.
    let stale = profile.root().join("11111111-1111-4111-8111-111111111111");
    fs::create_dir(&stale).unwrap();
    fs::set_permissions(&stale, fs::Permissions::from_mode(0o700)).unwrap();

    let value: serde_json::Value = serde_json::from_slice(&fs::read(profile.handoff()).unwrap()).unwrap();
    let socket = PathBuf::from(value["directory"].as_str().unwrap()).join("pty.sock");
    let aside = socket.with_extension("aside");
    fs::rename(&socket, &aside).unwrap();
    let second = profile.app();
    assert_eq!(second.adopt(), Adoption::NotYet);
    assert!(profile.handoff().exists());

    fs::rename(&aside, &socket).unwrap();
    assert_eq!(adopted(&second).len(), 1);
    assert!(!stale.exists());
    second.shutdown();
    assert!(profile.is_empty());
}

/// rust-only: the helper was busy, and took the ticket for an app that had stopped waiting.
#[test]
fn a_ticket_still_works_when_the_app_that_showed_it_gave_up_waiting() {
    let profile = Profile::short();
    let first = profile.app();
    let (session, window) = open_shell(&profile, &first);
    let (shell, helper) = (window.pid(), profile.helper_pid());
    restart(&first, session);
    let descriptor: serde_json::Value = serde_json::from_slice(&fs::read(profile.handoff()).unwrap()).unwrap();
    let registration = profile.registration();
    let text = |value: &serde_json::Value| value.as_str().unwrap().to_owned();

    send_signal("-STOP", helper);
    let mut claim = UnixStream::connect(text(&registration["socket"])).unwrap();
    let request =
        Request::Own { instance_id: text(&registration["instance_id"]), ticket: Some(text(&descriptor["ticket"])) };
    write_json(&mut claim, &Envelope { token: text(&registration["token"]), request }).unwrap();
    drop(claim);
    send_signal("-CONT", helper);
    // Until the helper is through with the claim, it refuses the ticket or takes it a second time.
    std::thread::park_timeout(Duration::from_millis(500));

    let second = profile.app();
    let handed = adopted(&second);
    assert!(is_running(shell));
    drop(attach(&second, &handed[0]));
    second.shutdown();
    assert!(!is_running(shell));
}

/// rust-only: no second helper starts while a handover may still be claimed, so one that died is
/// noticed at once and not when its ticket ends.
#[test]
fn a_helper_that_died_after_the_handover_is_not_waited_for() {
    let profile = Profile::short();
    let first = profile.app();
    let (session, _) = open_shell(&profile, &first);
    restart(&first, session);
    let helper = profile.helper_pid();
    send_signal("-KILL", helper);
    eventually("the helper to end", || !is_running(helper));

    let second = profile.app();
    assert_eq!(second.adopt(), Adoption::Nothing);
    assert!(profile.is_empty(), "its handoff and its folder are gone");
    let (_, window) = open_shell(&profile, &second);
    assert!(is_running(window.pid()));
    second.shutdown();
}

#[test]
fn a_helper_nobody_comes_back_for_ends_when_its_ticket_does() {
    let profile = Profile::new();
    let app = profile.app_with(Duration::from_millis(400));
    let (session, window) = open_shell(&profile, &app);
    let (shell, helper) = (window.pid(), profile.helper_pid());
    restart(&app, session);
    assert!(is_running(shell));
    eventually("the helper to give up", || !is_running(helper));
    assert!(!is_running(shell));
}

/// As `runShutdownAndQuit` shuts the daemon down when the update's installer did not start.
#[test]
fn shells_handed_to_an_update_that_never_started_are_ended() {
    let profile = Profile::new();
    let first = profile.app();
    first.end_handoff();
    let (session, window) = open_shell(&profile, &first);
    let (shell, helper) = (window.pid(), profile.helper_pid());
    first.end_handoff();
    assert!(is_running(shell), "nothing was handed over");
    restart(&first, session);

    // Another app that came for them keeps them, whatever the last one does afterwards.
    let descriptor = fs::read(profile.handoff()).unwrap();
    let second = profile.app();
    let handed = adopted(&second);
    fs::write(profile.handoff(), descriptor).unwrap();
    fs::set_permissions(profile.handoff(), fs::Permissions::from_mode(0o600)).unwrap();
    first.end_handoff();
    assert!(is_running(shell), "they belong to the next app now");

    restart(&second, attach(&second, &handed[0]).0);
    second.end_handoff();
    assert!(!is_running(helper) && !is_running(shell));
    assert!(profile.is_empty());
}

// --- Quit, crash and leftovers ---------------------------------------------------------------

#[test]
fn an_app_that_dies_without_a_handoff_takes_its_shells_with_it() {
    let profile = Profile::new();
    let app = profile.app();
    let (session, window) = open_shell(&profile, &app);
    let (shell, helper) = (window.pid(), profile.helper_pid());
    drop(session);
    drop(app);
    eventually("the helper to notice", || !is_running(helper));
    assert!(!is_running(shell));
    assert!(profile.is_empty());
}

/// rust-only: main #1159 "shutdown stops daemon even after owner socket drops and escalates to SIGKILL when daemon ignores shutdown"
#[test]
fn a_helper_that_ignores_shutdown_is_killed() {
    let profile = Profile::new();
    let app = profile.app();
    let (session, _) = open_shell(&profile, &app);
    drop(session);
    let helper = profile.helper_pid();
    // A stopped process answers nothing and keeps SIGTERM waiting.
    send_signal("-STOP", helper);
    app.shutdown();
    assert!(!is_running(helper));
    assert!(profile.is_empty());
    let refused = app.create(&shell_in(&profile.user_data, "ws")).unwrap_err();
    assert_eq!(refused, HelperError::Closed, "nothing starts after a quit");
}

/// rust-only: main #1159 "startup adoption reaps orphaned daemon and stale runtime directory left behind after SIGKILL without handoff.json"
#[test]
fn a_launch_cleans_up_after_a_helper_that_was_killed_or_forgotten() {
    // Killed: only its folder is left.
    let profile = Profile::new();
    let app = profile.app();
    let (session, _) = open_shell(&profile, &app);
    send_signal("-KILL", profile.helper_pid());
    drop(session);
    let next = profile.app();
    assert!(next.has_leftovers());
    assert_eq!(next.adopt(), Adoption::Nothing);
    assert!(profile.is_empty());

    // Forgotten: it still runs, and its app went away without a word.
    let app = profile.app();
    let (session, _) = open_shell(&profile, &app);
    restart(&app, session);
    fs::remove_file(profile.handoff()).unwrap();
    let helper = profile.helper_pid();
    assert_eq!(profile.app().adopt(), Adoption::Nothing);
    assert!(!is_running(helper));
    assert!(profile.is_empty());
}

/// rust-only: at the helper; hosted_terminals.rs has main's case.
#[test]
fn a_new_helper_takes_over_when_the_last_one_crashed() {
    let profile = Profile::new();
    let app = profile.app();
    let (session, window) = open_shell(&profile, &app);
    send_signal("-KILL", profile.helper_pid());
    eventually("the window to hear of it", || window.seen().failed.is_some());
    let (next, window) = open_shell(&profile, &app);
    assert!(is_running(window.pid()));
    assert_ne!(next.id(), session.id(), "the lost window cannot find the new shell");
    app.shutdown();
}

// --- Trust -----------------------------------------------------------------------------------

/// rust-only: main #1159 "verifyOpencodePtyBinary rejects missing, tampered, non-executable, and wrong-arch binaries"
#[test]
fn only_a_helper_nobody_else_could_change_is_started() {
    let temp = tempfile::tempdir().unwrap();
    let copy = temp.path().join("aiden-pty");
    let refused = |binary: &Path, trust| matches!(verify_binary(binary, trust), Err(HelperError::Binary(_)));
    assert!(refused(&copy, Trust::Development), "missing");
    fs::copy(HELPER, &copy).unwrap();
    fs::set_permissions(&copy, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(verify_binary(&copy, Trust::Development), Ok(()));
    if cfg!(target_os = "macos") {
        assert!(refused(&copy, Trust::Packaged), "a packaged app needs Aiden's signature");
    }
    let link = temp.path().join("link");
    std::os::unix::fs::symlink(&copy, &link).unwrap();
    assert!(refused(&link, Trust::Development), "a link");
    fs::set_permissions(&copy, fs::Permissions::from_mode(0o775)).unwrap();
    assert!(refused(&copy, Trust::Development), "writable by others");
    fs::set_permissions(&copy, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(refused(&copy, Trust::Development), "not executable");

    let profile = Profile::new();
    let config = Config { binary: temp.path().join("none"), ..profile.config() };
    let error = PtyHelper::new(config, Arc::new(SystemClock::new())).create(&shell_in(temp.path(), "ws")).unwrap_err();
    assert!(matches!(error, HelperError::Binary(_)) && error.allows_fallback());
}

/// rust-only: main #1159 "discover refuses insecurely permissioned service.json before trusting or connecting"
#[test]
fn a_registration_others_can_read_is_refused() {
    let profile = Profile::new();
    let first = profile.app();
    let (session, _) = open_shell(&profile, &first);
    let helper = profile.helper_pid();
    restart(&first, session);
    let registration = profile.helper_folder().join("service.json");
    fs::set_permissions(&registration, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(profile.app().adopt(), Adoption::Nothing);
    assert!(!profile.handoff().exists());
    // Its registration is not believed, so nothing it says is used to end the helper either. It
    // ends itself, with the ticket.
    assert!(is_running(helper));
    send_signal("-TERM", helper);
}

#[test]
fn a_helper_of_another_kind_is_never_contacted_or_stopped() {
    for (protocol, implementation, revision) in [
        (PROTOCOL_VERSION, "opencode-pty", REVISION),
        (PROTOCOL_VERSION + 1, IMPLEMENTATION, REVISION),
        (PROTOCOL_VERSION, IMPLEMENTATION, REVISION + 1),
    ] {
        let profile = Profile::short();
        let folder = profile.root().join("22222222-2222-4222-8222-222222222222");
        for path in [profile.root(), folder.clone()] {
            fs::create_dir(&path).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let socket = folder.join("pty.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        fs::set_permissions(&socket, fs::Permissions::from_mode(0o600)).unwrap();
        let mut stranger = Command::new("/bin/sleep").arg("60").stdin(Stdio::null()).spawn().unwrap();
        let write = |path: PathBuf, value: serde_json::Value| {
            fs::write(&path, value.to_string()).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        };
        write(
            folder.join("service.json"),
            serde_json::json!({
                "instance_id": "i", "pid": stranger.id(), "protocol": protocol, "socket": socket, "token": "secret",
                "features": [], "implementation": implementation, "revision": revision,
            }),
        );
        write(
            profile.handoff(),
            serde_json::json!({
                "version": 1, "directory": folder, "instanceId": "i", "ticket": "t",
                "expiresAt": SystemClock::new().now_ms() + 60_000,
            }),
        );

        assert_eq!(profile.app().adopt(), Adoption::Nothing);
        listener.set_nonblocking(true).unwrap();
        while let Ok((mut stream, _)) = listener.accept() {
            stream.set_nonblocking(false).unwrap();
            let mut sent = Vec::new();
            stream.read_to_end(&mut sent).unwrap();
            assert!(
                sent.is_empty(),
                "nothing, least of all a token, is sent to {implementation} {protocol}.{revision}"
            );
        }
        assert!(matches!(stranger.try_wait(), Ok(None)), "a process that is not the helper is left alone");
        stranger.kill().unwrap();
        stranger.wait().unwrap();
    }
}

/// rust-only: main signals the daemon's old number at shutdown whoever has it by then
/// (opencode-pty-daemon.ts:1790).
#[test]
fn a_quit_never_stops_the_process_that_got_a_dead_helpers_number() {
    let profile = Profile::short();
    let folder = profile.root().join("33333333-3333-4333-8333-333333333333");
    for path in [profile.root(), folder.clone()] {
        fs::create_dir(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let socket = folder.join("pty.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let mut stranger = Command::new("/bin/sleep").arg("60").stdin(Stdio::null()).spawn().unwrap();
    let pid = stranger.id();
    let write = |path: PathBuf, value: serde_json::Value| {
        fs::write(&path, value.to_string()).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    };
    write(
        folder.join("service.json"),
        serde_json::json!({
            "instance_id": "i", "pid": pid, "protocol": PROTOCOL_VERSION, "socket": socket, "token": "secret",
            "features": [], "implementation": IMPLEMENTATION, "revision": REVISION,
        }),
    );
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o600)).unwrap();
    write(
        profile.handoff(),
        serde_json::json!({
            "version": 1, "directory": folder, "instanceId": "i", "ticket": "t",
            "expiresAt": SystemClock::new().now_ms() + 60_000,
        }),
    );
    // A compatible helper, until it has been claimed. Then it is gone and its number is taken.
    let helper = std::thread::spawn(move || {
        for answer in [
            Response::Pong {
                instance_id: "i".to_owned(),
                pid,
                protocol: PROTOCOL_VERSION,
                implementation: IMPLEMENTATION.to_owned(),
                revision: REVISION,
            },
            Response::Owned,
        ] {
            let (mut stream, _) = listener.accept().unwrap();
            read_json::<Envelope>(&mut stream).unwrap();
            write_json(&mut stream, &answer).unwrap();
        }
    });
    let app = profile.app();
    assert_eq!(app.adopt(), Adoption::Adopted(Vec::new()));
    helper.join().unwrap();
    app.shutdown();
    assert!(matches!(stranger.try_wait(), Ok(None)), "another program has the number now");
    assert!(profile.is_empty());
    stranger.kill().unwrap();
    stranger.wait().unwrap();
}

/// rust-only: a shell the app can no longer reach is not reported as ended, and can be found again.
#[test]
fn a_shell_whose_window_could_not_attach_is_lost_and_found() {
    let profile = Profile::new();
    let app = profile.app();
    let (first, _) = open_shell(&profile, &app);
    let socket = PathBuf::from(profile.registration()["socket"].as_str().unwrap());
    let aside = socket.with_extension("aside");
    let window = Window::default();
    let (from, to) = (socket.clone(), aside.clone());
    window.seen().on_start = Some(Box::new(move || fs::rename(from, to).unwrap()));
    let (session, window) = open_in(window, &app, Start::Create(shell_in(&profile.user_data, "ws")));
    eventually("the window to lose it", || window.seen().lost.is_some());
    {
        let seen = window.seen();
        assert!(!seen.exited && seen.failed.is_none());
    }
    fs::rename(&aside, &socket).unwrap();

    let pid = window.pid();
    let (session, window) = open(&app, Start::Resume(session.detach(false)));
    window.wait_for("ready>");
    assert_eq!(window.pid(), pid);
    session.close();
    eventually("the shell to end", || window.seen().exited);
    drop(first);
    app.shutdown();
}

/// rust-only: main connects through the handoff first too (opencode-pty-daemon.ts:1532).
#[test]
fn a_new_terminal_takes_over_the_last_apps_shells_first() {
    let profile = Profile::new();
    let first = profile.app();
    let (session, _) = open_shell(&profile, &first);
    let handed = restart(&first, session);
    let helper = profile.helper_pid();

    let second = profile.app();
    let (_new, window) = open_shell(&profile, &second);
    assert!(is_running(window.pid()));
    assert_eq!(profile.helper_pid(), helper, "no second helper");
    assert_eq!(adopted(&second), [handed], "they are still there for whoever asks for them");
    second.shutdown();
}

/// rust-only: ignored signals pass from program to program, and the helper gets the app's.
#[test]
fn ctrl_c_works_in_a_shell_whose_app_ignores_it() {
    let profile = Profile::new();
    let starter = profile.user_data.join("aiden-pty");
    fs::write(&starter, format!("#!/bin/sh\ntrap '' HUP INT QUIT\nexec '{HELPER}' \"$@\"\n")).unwrap();
    fs::set_permissions(&starter, fs::Permissions::from_mode(0o755)).unwrap();
    let app = Arc::new(PtyHelper::new(Config { binary: starter, ..profile.config() }, Arc::new(SystemClock::new())));
    let (session, window) = open_shell(&profile, &app);
    session.write(b"sleep 60; echo interr''upted\r");
    window.wait_for("sleep 60");
    // The first one may come before the shell has started the job.
    eventually("the job to end", || {
        session.write(b"\x03");
        std::thread::park_timeout(Duration::from_millis(100));
        window.text().contains("interrupted") || window.text().matches("ready>").count() > 1
    });
    session.write(b"clear; sh -c 'kill -HUP $$; echo surv''ived'; echo do''ne\r");
    window.wait_for("done");
    assert!(!window.text().contains("survived"), "{}", window.text());
    app.shutdown();
}

#[test]
fn a_shell_gets_the_environment_it_was_given_and_not_the_helpers() {
    let profile = Profile::new();
    let app = profile.app();
    let (session, window) = open_shell(&profile, &app);
    session.write(b"clear; env | grep -c CARGO; echo pty-$(ps -o comm= -p $PPID | grep -c aiden-pty)\r");
    window.wait_for("pty-1");
    assert!(window.text().lines().any(|line| line == "0"), "no CARGO variables: {}", window.text());
    app.shutdown();
}

// --- One app, many windows -------------------------------------------------------------------

#[test]
fn a_detached_shell_keeps_running_and_comes_back_as_it_was_left() {
    let profile = Profile::new();
    let app = profile.app();
    let (session, window) = open_shell(&profile, &app);
    let pid = window.pid();
    let go = profile.user_data.join("go");
    // Asks the terminal for its cursor while no window is there to answer.
    let program = format!(
        "clear; echo wait''ing; while [ ! -e '{}' ] && [ -d '{}' ]; do sleep 0.05; done; stty raw -echo; printf '\\033[6n'; r=$(dd bs=1 count=6 2>/dev/null | tr '\\033' E); stty sane; echo; echo \"answer=$r\"; printf '\\033[?1049hfull\\033[5;9H'; touch '{}'; sleep 60\r",
        go.display(),
        profile.user_data.display(),
        profile.user_data.join("asked").display()
    );
    session.write(program.as_bytes());
    window.wait_for("waiting");
    let detached = session.detach(true);
    assert_eq!(app.list(Some("ws")).unwrap().len(), 1);
    assert_eq!(app.list(Some("other")).unwrap(), []);
    fs::write(&go, "").unwrap();
    eventually("the program to go on", || profile.user_data.join("asked").exists());

    let (session, window) = open(&app, Start::Resume(detached));
    window.wait_for("full");
    assert_eq!(window.pid(), pid);
    {
        let seen = window.seen();
        let screen = seen.screen.as_ref().unwrap();
        assert!(screen.is_alternate_screen());
        assert_eq!(screen.visible_cursor(), Some((8, 4)));
        let missed = String::from_utf8_lossy(&seen.missed).into_owned();
        assert!(missed.contains("answer=E["), "the helper answered for the window: {missed:?}");
    }
    session.close();
    eventually("the shell to end", || window.seen().exited);
    assert!(!is_running(pid));
    eventually("the helper to forget it", || app.list(None).unwrap().is_empty());
    app.shutdown();
}

#[test]
fn a_shell_is_sized_and_hung_up_like_one_in_a_terminal() {
    let profile = Profile::new();
    let app = profile.app();
    let (session, window) = open_shell(&profile, &app);
    session.resize(101, 33);
    session.write(b"stty size\r");
    window.wait_for("33 101");

    // One that ignores the hang-up is killed after its grace.
    session.write(b"trap '' HUP; echo stub''born\r");
    window.wait_for("stubborn");
    let pid = window.pid();
    session.close();
    eventually("the shell to be killed", || window.seen().exited);
    assert!(!is_running(pid));

    // And one that exits by itself says so.
    let (session, window) = open_shell(&profile, &app);
    session.write(b"echo last; exit\r");
    eventually("the shell to exit", || window.seen().exited);
    assert!(window.text().contains("last"));
    app.shutdown();
}

#[test]
fn a_flood_of_output_arrives_whole_and_in_order() {
    let profile = Profile::new();
    let app = profile.app();
    let (session, window) = open_shell(&profile, &app);
    // About 4 MiB, four times what the helper keeps.
    session.write(b"i=0; while [ $i -lt 40000 ]; do echo \"$i xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\"; i=$((i+1)); done; echo done-$i\r");
    window.wait_for("done-40000");
    {
        let seen = window.seen();
        let mut screen = seen.screen.clone().unwrap();
        screen.select_all();
        let numbers: Vec<u32> = screen
            .selection_text()
            .lines()
            .filter(|line| line.contains(" xxxx"))
            .filter_map(|line| line.split(' ').next()?.parse().ok())
            .collect();
        assert!(numbers.len() > 1_000);
        assert!(numbers.windows(2).all(|pair| pair[1] == pair[0] + 1), "no line is lost or repeated");
        assert_eq!(numbers.last(), Some(&39_999));
        assert_eq!(seen.restored, 0, "the window never had to start over");
    }
    app.shutdown();
}
