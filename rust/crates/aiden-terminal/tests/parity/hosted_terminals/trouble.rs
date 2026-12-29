//! rust-only: what becomes of shells when the helper is busy, stopped or slow to answer, and of
//! those this app never heard of. No shell may run on where nobody can find or end it.

use std::os::unix::net::UnixStream;

use aiden_terminal::helper::protocol::{CreatePty, Envelope, ProcessInfo, Request, Response, read_json, write_json};

use super::*;

/// The running helper, as its registration names it.
struct Helper {
    pid: u32,
    socket: PathBuf,
    token: String,
}

impl Helper {
    fn of(user_data: &Path) -> Self {
        let mut found = fs::read_dir(user_data.join("pty-helper")).must().flatten().filter_map(|entry| {
            let text = fs::read_to_string(entry.path().join("service.json")).ok()?;
            serde_json::from_str::<serde_json::Value>(&text).ok()
        });
        let registration = found.next().must();
        assert!(found.next().is_none(), "one helper");
        Self {
            pid: u32::try_from(registration["pid"].as_u64().must()).must(),
            socket: PathBuf::from(registration["socket"].as_str().must()),
            token: registration["token"].as_str().must().to_owned(),
        }
    }

    fn signal(&self, signal: &str) {
        assert!(Command::new("/bin/kill").args([signal, &self.pid.to_string()]).status().must().success());
    }

    /// Nobody can reach the helper until the answer is called.
    fn hide(&self) -> impl FnOnce() + use<> {
        let (socket, aside) = (self.socket.clone(), self.socket.with_extension("aside"));
        fs::rename(&socket, &aside).must();
        move || fs::rename(&aside, &socket).must()
    }

    fn ask(&self, request: Request) -> Response {
        let mut stream = UnixStream::connect(&self.socket).must();
        write_json(&mut stream, &Envelope { token: self.token.clone(), request }).must();
        read_json(&mut stream).must().must()
    }

    fn shells(&self) -> Vec<ProcessInfo> {
        let Response::Processes { processes } = self.ask(Request::List { mode: None }) else { panic!("no list") };
        processes
    }

    /// Starts a shell the app does not know of.
    fn start_unknown(&self, folder: &Path) -> ProcessInfo {
        let request = CreatePty {
            program: "/bin/sh".to_owned(),
            args: vec!["-i".to_owned()],
            cwd: folder.to_string_lossy().into_owned(),
            env: [("PATH".to_owned(), "/usr/bin:/bin".to_owned()), ("PS1".to_owned(), "found> ".to_owned())].into(),
            group_id: "ws".to_owned(),
            cols: 80,
            rows: 24,
            ..CreatePty::default()
        };
        let Response::Created { process } = self.ask(Request::CreatePty(request)) else { panic!("no shell") };
        process
    }
}

/// It writes megabytes between any two requests, so its screen and its output must come together.
#[test]
fn a_shell_that_never_stops_writing_comes_back() {
    let temp = tempfile::tempdir().unwrap();
    let mut app = App::launch(temp.path());
    let mut pane = app.open();
    let shell = pane.shell_pid();
    // A colour for every character makes the screen's checkpoint slow to take and to send.
    let line = "l=; i=0; while [ $i -lt 400 ]; do l=\"$l\\033[3$((i % 7 + 1))m0\"; i=$((i + 1)); done; yes \"$(printf \"$l\")\"\r";
    pane.write_input(line.as_bytes());
    wait_for(&pane, "0000000");
    for _ in 0..5 {
        app.hosting.detach([pane]);
        pane = app.resume_only();
        assert_eq!(pane.shell_pid(), shell);
        let before = pane.revision();
        eventually("more output", || {
            assert_ne!(pane.phase(), TerminalPhase::Exited, "{:?}", pane.failure());
            pane.revision() > before + 5
        });
        wait_for(&pane, "0000000");
    }
    pane.write_input(b"\x03");
    pane.write_input(b"clear; echo $((80 + 1))-caught-up\r");
    wait_for(&pane, "81-caught-up");
    app.quit(vec![pane], false);
}

#[test]
fn a_pane_that_loses_its_shell_gives_it_back_to_find_again() {
    let temp = tempfile::tempdir().unwrap();
    let mut app = App::launch(temp.path());
    let pane = app.open();
    let shell = pane.shell_pid().unwrap();
    app.hosting.detach([pane]);
    let helper = Helper::of(temp.path());
    let lose = |app: &mut App| {
        let shell = app.take("ws").remove(0);
        let sessions = app.sessions.clone();
        let pane =
            app.pane(&app.user_data, |spec, clock, on_wake| LocalPty::resume(spec, shell, sessions, clock, on_wake));
        eventually("the pane to give up", || pane.phase() == TerminalPhase::Exited);
        assert!(pane.failure().unwrap().contains("still running"), "{:?}", pane.failure());
        pane
    };

    let show = helper.hide();
    let pane = lose(&mut app);
    app.hosting.detach([pane]);
    assert_eq!(app.hosting.workspaces().collect::<Vec<_>>(), ["ws"]);
    show();
    let pane = app.resume_only();
    wait_for(&pane, "ready>");
    assert_eq!(pane.shell_pid(), Some(shell));

    // Closing one that is out of reach ends its shell as soon as it can be.
    app.hosting.detach([pane]);
    let show = helper.hide();
    drop(lose(&mut app));
    assert!(session_has_members(shell));
    show();
    assert_eq!(app.hosting.close_and_wait("ws", &app.sessions), Ok(()));
    assert!(!session_has_members(shell));
    app.quit(Vec::new(), false);
}

/// Main keeps such a request from starting the same shell twice (`isDaemonFallbackError`).
#[test]
fn a_shell_the_helper_started_too_late_is_not_left_behind() {
    let temp = tempfile::tempdir().unwrap();
    let mut app = App::launch(temp.path());
    let first = app.open();
    let helper = Helper::of(temp.path());
    helper.signal("-STOP");
    let mut late = app.pane(temp.path(), LocalPty::spawn_deferred);
    eventually("the pane to give up", || late.phase() == TerminalPhase::Exited);
    assert!(!late.take_opened(), "no second shell is started without the helper");
    assert!(late.failure().is_some());
    let refused = app.hosting.close_and_wait("ws", &app.sessions);
    assert!(refused.unwrap_err().contains("could not verify"), "nobody can tell what runs there");

    helper.signal("-CONT");
    // The helper starts it, finds nobody waiting, and ends it. It numbers its shells in turn.
    let mut last = helper.shells()[0].id;
    eventually("the late shell", || {
        let next = helper.start_unknown(temp.path()).id;
        helper.ask(Request::Terminate { id: next });
        std::mem::replace(&mut last, next) + 1 != next
    });
    eventually("only the first shell", || helper.shells().len() == 1);
    app.hosting.detach([first, late]);
    assert_eq!(app.hosting.close_and_wait("ws", &app.sessions), Ok(()));
    assert_eq!(helper.shells(), []);
    app.quit(Vec::new(), false);
}

/// As `listForWorkspace` and `terminateDaemonWorkspacePtys`, which ask the daemon itself.
#[test]
fn shells_nobody_here_knows_of_are_shown_or_ended() {
    let temp = tempfile::tempdir().unwrap();
    let mut app = App::launch(temp.path());
    drop(app.open());
    let helper = Helper::of(temp.path());
    let shown = helper.start_unknown(temp.path()).pid.unwrap();
    app.hosting.look("another", &app.sessions);
    eventually("nothing there", || !app.arrived() && !app.hosting.may_arrive("another"));
    app.hosting.look("ws", &app.sessions);
    eventually("the shell", || app.arrived());
    let pane = app.resume_only();
    assert_eq!(pane.shell_pid(), Some(shown));
    assert!(pane.has_typed(), "closing it asks first");
    drop(pane);

    let ended = helper.start_unknown(temp.path()).pid.unwrap();
    assert_eq!(app.hosting.close_and_wait("ws", &app.sessions), Ok(()));
    assert!(!session_has_members(shown) && !session_has_members(ended));

    // And the next app hears of one this app never did.
    let pane = app.open();
    let handed_on = helper.start_unknown(temp.path()).pid.unwrap();
    app.quit(vec![pane], true);
    let mut app = App::launch(temp.path());
    eventually("the shells", || app.arrived());
    let mut found: Vec<_> = app.take("ws").into_iter().map(|shell| app.resume(shell)).collect();
    assert_eq!(found.len(), 2);
    assert!(found.iter().any(|pane| pane.shell_pid() == Some(handed_on)));
    found.clear();
    app.quit(Vec::new(), false);
}

/// One pane, handed over to an app that cannot reach the helper yet.
fn handed_out_of_reach(user_data: &Path) -> (App, u32, impl FnOnce() + use<>) {
    let app = App::launch(user_data);
    let pane = app.open();
    let shell = pane.shell_pid().must();
    app.quit(vec![pane], true);
    let show = Helper::of(user_data).hide();
    (App::launch(user_data), shell, show)
}

#[test]
fn a_terminal_opened_while_the_helper_is_silent_does_not_cost_the_old_ones() {
    let temp = tempfile::tempdir().unwrap();
    let (mut app, shell, show) = handed_out_of_reach(temp.path());
    let mut new = app.open();
    new.write_input(b"echo $((90 + 1))-new\r");
    wait_for(&new, "91-new");
    assert!(temp.path().join("pty-helper/handoff.json").exists());
    assert!(!app.arrived() && app.hosting.is_adopting());

    show();
    eventually("the shells back", || app.arrived());
    let pane = app.resume_only();
    wait_for(&pane, "ready>");
    assert_eq!(pane.shell_pid(), Some(shell));
    app.quit(vec![pane, new], false);
}

/// rust-only: main gives the helper 5 s and then ends every shell (opencode-pty-daemon-client.ts).
#[test]
fn a_helper_that_is_slow_to_answer_at_the_restart_keeps_the_shells() {
    let temp = tempfile::tempdir().unwrap();
    let app = App::launch(temp.path());
    let pane = app.open();
    let shell = pane.shell_pid().unwrap();
    let helper = Helper::of(temp.path());
    helper.signal("-STOP");
    let busy = std::thread::spawn(move || {
        std::thread::park_timeout(Duration::from_secs(6));
        helper.signal("-CONT");
    });
    app.quit(vec![pane], true);
    busy.join().unwrap();
    assert!(session_has_members(shell), "it waits for the next app");
    let mut app = App::launch(temp.path());
    eventually("the shell back", || app.arrived());
    let pane = app.resume_only();
    assert_eq!(pane.shell_pid(), Some(shell));
    app.quit(vec![pane], false);
    assert!(!session_has_members(shell));
}

/// rust-only: one that never answers cannot say where its shells are, so they end with it.
#[test]
fn a_helper_that_never_answers_at_the_restart_is_ended_with_its_shells() {
    let temp = tempfile::tempdir().unwrap();
    let app = App::launch(temp.path());
    let pane = app.open();
    let shell = pane.shell_pid().unwrap();
    Helper::of(temp.path()).signal("-STOP");
    let clock = SystemClock::new();
    let started = clock.monotonic();
    app.quit(vec![pane], true);
    // The window allows its terminals 12 s (kernel_features/teardown.rs).
    assert!(clock.monotonic() - started < Duration::from_secs(12));
    eventually("the shell to end", || !session_has_members(shell));
}

#[test]
fn shells_nobody_got_to_yet_are_left_to_the_next_restart() {
    let temp = tempfile::tempdir().unwrap();
    let (app, shell, show) = handed_out_of_reach(temp.path());
    app.quit(Vec::new(), true);
    show();
    let mut app = App::launch(temp.path());
    eventually("the shells back", || app.arrived());
    let pane = app.resume_only();
    assert_eq!(pane.shell_pid(), Some(shell));
    app.quit(vec![pane], false);
}

#[test]
fn a_workspace_removed_before_its_shells_arrive_ends_them() {
    let temp = tempfile::tempdir().unwrap();
    let (mut app, shell, show) = handed_out_of_reach(temp.path());
    // Not while nobody can say what runs there.
    let refused = app.hosting.close_and_wait("ws", &app.sessions);
    assert!(refused.unwrap_err().contains("could not verify"));
    show();
    eventually("the shell to end as it arrives", || {
        assert!(!app.arrived(), "it is not shown");
        !session_has_members(shell)
    });
    assert_eq!(app.hosting.close_and_wait("ws", &app.sessions), Ok(()));
    app.quit(Vec::new(), false);

    // Once the helper answers, the removal itself waits for them.
    let app = App::launch(temp.path());
    let pane = app.open();
    let shell = pane.shell_pid().unwrap();
    app.quit(vec![pane], true);
    let mut app = App::launch(temp.path());
    assert_eq!(app.hosting.close_and_wait("ws", &app.sessions), Ok(()));
    assert!(!session_has_members(shell));
    app.quit(Vec::new(), false);
}

/// rust-only: a card's removal of a worktree waits on a thread of its own, away from the window.
#[test]
fn a_removal_away_from_the_window_ends_the_shells_that_are_still_arriving() {
    let temp = tempfile::tempdir().unwrap();
    let (mut app, shell, show) = handed_out_of_reach(temp.path());
    let asked = std::cell::Cell::new(0);
    let close = |app: &mut App| {
        asked.set(asked.get() + 1);
        assert!(!app.arrived(), "it is not shown");
        Ok(app.hosting.close_to_wait("ws", &app.sessions))
    };
    let refused = close_from_elsewhere(|| close(&mut app));
    assert!(refused.unwrap_err().contains("could not verify"), "nobody can tell what runs there");
    assert!(asked.get() > 1 && session_has_members(shell));
    show();
    assert_eq!(close_from_elsewhere(|| close(&mut app)), Ok(()));
    assert!(!session_has_members(shell));

    // A shell on nobody's list ends too, and an unreachable window is not a closed terminal.
    let unknown = Helper::of(temp.path()).start_unknown(temp.path()).pid.unwrap();
    assert_eq!(close_from_elsewhere(|| close(&mut app)), Ok(()));
    assert!(!session_has_members(unknown));
    assert_eq!(close_from_elsewhere(|| Err("closed".to_owned())), Err("closed".to_owned()));
    app.quit(Vec::new(), false);
}

const IGNORING: &str = "AIDEN_TEST_IGNORES_SIGNALS";

/// A shell of the app's own, when the app was started with `nohup` or as a background job.
#[test]
fn ctrl_c_works_without_a_helper_in_an_app_that_ignores_it() {
    let name = "hosted_terminals::trouble::ctrl_c_works_without_a_helper_in_an_app_that_ignores_it";
    if aiden_core::EnvSnapshot::capture([IGNORING]).get(IGNORING).is_none() {
        let test = std::env::current_exe().unwrap();
        let output = Command::new("/bin/sh")
            .args(["-c", "trap '' HUP INT QUIT; exec \"$0\" --exact \"$1\" --nocapture"])
            .arg(test)
            .arg(name)
            .env(IGNORING, "1")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success() && said.contains("1 passed"), "{said}");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let app = App::launch_with(temp.path(), &temp.path().join("no-such-helper"));
    let mut pane = app.open();
    pane.write_input(b"sleep 60\r");
    eventually("the job", || pane.foreground_command().as_deref() == Some("sleep"));
    pane.write_input(b"\x03");
    eventually("the prompt", || pane.foreground_command().is_none());
}
