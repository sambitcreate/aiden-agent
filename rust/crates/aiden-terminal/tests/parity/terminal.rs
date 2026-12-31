//! port-of: main/services/terminal.test.ts
//!
//! node-pty, its `spawn-helper` and the renderer-document owners have no counterpart: the desktop
//! app holds its sessions itself and starts them on the thread that shows them. Those cases are
//! excluded in the ledger. Sessions here run a real `/bin/sh` on a real PTY.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_core::{Clock, Platform, SystemClock};
use aiden_terminal::{
    CloseCheck, FOREGROUND_CONFIRM_MS, ForegroundState, ForegroundStateIo, ForegroundTracker, KILL_GRACE_MS, LocalPty,
    MAX_TERMINAL_SESSIONS, PtySpec, SessionAudit, ShellExit, SystemForegroundIo, TerminalPhase, WorkspaceSessions,
    admit_terminal_session, choose_shell, default_shell_candidates, foreground_command_name, parse_foreground_state,
    parse_proc_stat_cpu_ms, program_a_close_would_stop, read_foreground_state, read_history, resolve_shell,
};

// --- Harness ---------------------------------------------------------------------------------

fn pause(ms: u64) {
    let clock = SystemClock::new();
    let until = clock.monotonic() + Duration::from_millis(ms);
    while clock.monotonic() < until {
        std::thread::park_timeout(Duration::from_millis(5));
    }
}

fn eventually(what: &str, mut done: impl FnMut() -> bool) {
    let clock = SystemClock::new();
    let deadline = clock.monotonic() + Duration::from_secs(20);
    while !done() {
        assert!(clock.monotonic() < deadline, "timed out waiting for {what}");
        pause(15);
    }
}

fn sh_in(dir: &Path, workspace: &str, env: &[(String, String)], sessions: Option<&WorkspaceSessions>) -> LocalPty {
    let mut pty = LocalPty::spawn_deferred(
        PtySpec {
            id: 1,
            workspace_id: workspace.to_owned(),
            cwd: dir,
            platform: Platform::current(),
            shell_env: Some("/bin/sh"),
            env: Some(env),
            cols: 80,
            rows: 24,
            history_path: dir.join("history.log"),
        },
        Arc::new(SystemClock::new()),
        Arc::new(|| {}),
    );
    if let Some(sessions) = sessions {
        pty.track_in(sessions.clone());
    }
    pty.ensure_started();
    pty
}

/// The bootstrap shell drops an exported `PS1`, so the prompt comes from the `ENV` file.
fn plain_env(dir: &Path) -> Vec<(String, String)> {
    let startup = dir.join("startup.sh");
    assert!(std::fs::write(&startup, "PS1='ready> '\n").is_ok(), "the startup file is written");
    [
        ("PATH", "/usr/bin:/bin:/usr/sbin:/sbin".to_owned()),
        ("HOME", dir.display().to_string()),
        ("SHELL", "/bin/sh".to_owned()),
        ("ENV", startup.display().to_string()),
    ]
    .map(|(key, value)| (key.to_owned(), value))
    .to_vec()
}

fn shown(pty: &LocalPty) -> String {
    pty.with_screen(|vt| vt.visible_text())
}

/// A started `/bin/sh` showing its prompt, with its pid known.
fn ready_sh(dir: &Path, workspace: &str, sessions: Option<&WorkspaceSessions>) -> LocalPty {
    let pty = sh_in(dir, workspace, &plain_env(dir), sessions);
    eventually("a prompt", || shown(&pty).contains("ready>") && pty.shell_pid().is_some());
    pty
}

/// Runs `sleep 60` with Ctrl-C at its default. When the tests run from a shell's background job
/// (`cargo test &`), every process here starts with SIGINT ignored, and a plain `sleep` would keep
/// ignoring it.
const INTERRUPTIBLE_SLEEP: &[u8] = b"perl -e '$SIG{INT} = \"DEFAULT\"; exec \"sleep\", \"60\"'\r";

/// Sessions whose jobs are audited with `ps`: any live process of that POSIX session.
fn audited() -> WorkspaceSessions {
    WorkspaceSessions::new(Arc::new(|shell| Ok(session_alive(shell))))
}

fn never_audited() -> WorkspaceSessions {
    WorkspaceSessions::new(Arc::new(|shell| panic!("audited shell {shell}")))
}

fn session_alive(shell: u32) -> bool {
    // `kill -0 -- -group` finds the shell's own group on every platform without a `sid` column.
    std::process::Command::new("kill")
        .args(["-0", "--", &format!("-{shell}")])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

const MISSING: i32 = 2;
const EXEC_FORMAT: i32 = 8;
const INVALID: i32 = 22;

// --- Starting a shell ------------------------------------------------------------------------

/// ts: invalid PTY identities never signal a process group or bypass the removal hold
#[test]
fn invalid_pty_identities_never_bypass_the_removal_hold() {
    let sessions = never_audited();
    sessions.track("managed-workspace", 0);
    for _ in 0..2 {
        let refused = sessions.wait_for_workspace("managed-workspace", Duration::from_millis(10));
        assert!(refused.expect_err("held").contains("cannot safely remove it in this session"));
    }
    assert_eq!(sessions.wait_for_workspace("other", Duration::from_millis(10)), Ok(()));
}

/// ts: shell resolution falls back to the first executable candidate
#[test]
fn shell_resolution_falls_back_to_the_first_executable_candidate() {
    let candidates = default_shell_candidates(Platform::Linux, Some("/definitely/not/a/shell"));
    assert_eq!(candidates[0], "/definitely/not/a/shell");
    let (shell, skipped) = resolve_shell(Platform::Linux, Some("/definitely/not/a/shell"));
    assert_ne!(shell, "/definitely/not/a/shell");
    assert!(skipped);

    let dir = tempfile::tempdir().expect("tempdir");
    let mut pty = LocalPty::spawn(
        PtySpec {
            id: 1,
            workspace_id: "workspace-1".to_owned(),
            cwd: dir.path(),
            platform: Platform::current(),
            shell_env: Some("/definitely/not/a/shell"),
            env: None,
            cols: 80,
            rows: 24,
            history_path: dir.path().join("history.log"),
        },
        Arc::new(SystemClock::new()),
        Arc::new(|| {}),
    );
    assert!(pty.take_opened());
    assert_ne!(pty.resolved_shell, "/definitely/not/a/shell");
    assert!(pty.preferred_shell_skipped);
}

/// ts: shell resolution rejects descriptively when no candidate is executable
#[test]
fn shell_resolution_rejects_descriptively_when_no_candidate_is_executable() {
    let error = choose_shell(&strings(&["/nope/a", "/nope/b"]), &|_| false, &mut |_| panic!("launched"))
        .expect_err("nothing to run");
    assert!(error.contains("No executable shell found"), "{error}");
    assert!(error.contains("\"/nope/a\", \"/nope/b\""), "{error}");
}

/// ts: shell retry loop falls back when the preferred shell fails to spawn
#[test]
fn shell_retry_loop_falls_back_when_the_preferred_shell_fails_to_spawn() {
    for code in [MISSING, EXEC_FORMAT] {
        let mut tried = Vec::new();
        let shell = choose_shell(&strings(&["/bin/zsh", "/bin/sh"]), &|_| true, &mut |shell| {
            tried.push(shell.to_owned());
            if shell == "/bin/zsh" { Err(io::Error::from_raw_os_error(code)) } else { Ok(()) }
        });
        assert_eq!(shell.as_deref(), Ok("/bin/sh"));
        assert_eq!(tried, ["/bin/zsh", "/bin/sh"]);
    }

    // For real: an executable `$SHELL` the system cannot run.
    let dir = tempfile::tempdir().expect("tempdir");
    let broken = dir.path().join("broken-shell");
    std::fs::write(&broken, "#!/definitely/not/an/interpreter\n").expect("write");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&broken, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    let broken = broken.to_string_lossy().into_owned();
    let pty = LocalPty::spawn(
        PtySpec {
            id: 1,
            workspace_id: "workspace-1".to_owned(),
            cwd: dir.path(),
            platform: Platform::current(),
            shell_env: Some(&broken),
            env: Some(&plain_env(dir.path())),
            cols: 80,
            rows: 24,
            history_path: dir.path().join("history.log"),
        },
        Arc::new(SystemClock::new()),
        Arc::new(|| {}),
    );
    assert_ne!(pty.resolved_shell, broken);
    assert!(matches!(pty.phase(), TerminalPhase::Live { .. }));
}

/// ts: a non-retryable spawn error surfaces immediately instead of falling back
#[test]
fn a_non_retryable_spawn_error_surfaces_immediately_instead_of_falling_back() {
    let mut attempts = 0;
    let error = choose_shell(&strings(&["/bin/zsh", "/bin/sh"]), &|_| true, &mut |_| {
        attempts += 1;
        Err(io::Error::from_raw_os_error(INVALID))
    })
    .expect_err("surfaced");
    assert_eq!(error, io::Error::from_raw_os_error(INVALID).to_string());
    assert_eq!(attempts, 1);
}

/// ts: all shells failing to spawn throws a descriptive error listing attempts
#[test]
fn all_shells_failing_to_spawn_gives_a_descriptive_error_listing_attempts() {
    let error = choose_shell(&strings(&["/bin/zsh", "/bin/bash"]), &|_| true, &mut |_| {
        Err(io::Error::from_raw_os_error(MISSING))
    })
    .expect_err("none launched");
    assert!(error.starts_with("Could not launch any shell (tried \"/bin/zsh\", \"/bin/bash\")."), "{error}");
    assert!(error.contains("Last failure: "), "{error}");
}

/// ts: the first candidate succeeding reports preferredShellSkipped false
#[test]
fn the_first_candidate_succeeding_reports_the_preferred_shell_was_not_skipped() {
    let dir = tempfile::tempdir().expect("tempdir");
    let pty = sh_in(dir.path(), "workspace-1", &plain_env(dir.path()), None);
    assert_eq!(pty.resolved_shell, "/bin/sh");
    assert!(!pty.preferred_shell_skipped);
}

// --- History ---------------------------------------------------------------------------------

/// ts: persisted history seeds a reopened terminal buffer
#[test]
fn persisted_history_seeds_a_reopened_terminal_buffer() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut pty = ready_sh(dir.path(), "workspace-1", None);
    pty.write_input(b"echo prior-$((40 + 2))\r");
    eventually("the command's output", || shown(&pty).contains("prior-42"));
    drop(pty);
    let reopened = sh_in(dir.path(), "workspace-1", &plain_env(dir.path()), None);
    assert!(shown(&reopened).contains("prior-42"));
}

/// ts: terminal history finishes before spawn and access is revalidated afterward
#[test]
fn terminal_history_is_restored_before_the_shell_starts() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("history.log"), "prior output\n").expect("seed");
    let mut pty = LocalPty::spawn_deferred(
        PtySpec {
            id: 1,
            workspace_id: "workspace-1".to_owned(),
            cwd: dir.path(),
            platform: Platform::current(),
            shell_env: Some("/bin/sh"),
            env: Some(&plain_env(dir.path())),
            cols: 80,
            rows: 24,
            history_path: dir.path().join("history.log"),
        },
        Arc::new(SystemClock::new()),
        Arc::new(|| {}),
    );
    assert!(!pty.is_started());
    assert!(shown(&pty).starts_with("prior output"));
    pty.ensure_started();
    eventually("the prompt", || shown(&pty).contains("ready>"));
    let text = shown(&pty);
    assert!(text.find("prior output") < text.find("ready>"), "{text}");
    eventually("the prompt on disk", || {
        read_history(&dir.path().join("history.log"), 1_000, 100_000).contains("ready>")
    });
    let saved = read_history(&dir.path().join("history.log"), 1_000, 100_000);
    assert_eq!(saved.matches("prior output").count(), 1, "restored text is not saved twice: {saved}");
}

// --- A session's life ------------------------------------------------------------------------

/// ts: an immediately exiting shell is observed and releases its session
#[test]
fn an_immediately_exiting_shell_is_observed_and_releases_its_session() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut env = plain_env(dir.path());
    let startup = dir.path().join("startup");
    std::fs::write(&startup, "exit 7\n").expect("startup");
    env.push(("ENV".to_owned(), startup.display().to_string()));
    let sessions = audited();
    let pty = sh_in(dir.path(), "workspace-1", &env, Some(&sessions));
    eventually("the shell to end", || pty.phase() == TerminalPhase::Exited);
    assert_eq!(pty.shell_pid(), None);
    drop(pty);
    assert_eq!(sessions.wait_for_workspace("workspace-1", Duration::from_secs(5)), Ok(()));
}

/// ts: terminal sessions cover input, resize, output, snapshot, history, and natural exit
#[test]
fn terminal_sessions_cover_input_resize_output_history_and_natural_exit() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("history.log"), "restored\n").expect("seed");
    let mut pty = ready_sh(dir.path(), "workspace-1", None);
    let (_, seen) = pty.output_since(0).expect("the prompt was observed");
    assert!(shown(&pty).starts_with("restored"));

    pty.write_input(b"");
    assert!(!pty.has_typed(), "empty input is not typing");
    pty.resize(999, 30);
    pty.write_input(b"echo live-$((1 + 1)) $(stty size)\r");
    assert!(pty.has_typed());
    eventually("the output", || shown(&pty).contains("live-2"));
    let mut sizes = String::new();
    eventually("the clamped size", || {
        pty.write_input(b"stty size\r");
        pause(50);
        sizes = shown(&pty);
        sizes.contains("30 500")
    });
    let (observed, _) = pty.output_since(seen).expect("observed");
    assert!(observed.contains("live-2"), "{observed}");
    assert!(!observed.contains("restored"), "replayed history is not new output");
    let read = pty.output_snapshot(aiden_terminal::pty::OUTPUT_KEPT_CHARS);
    assert!(read.text.starts_with("restored") && read.text.contains("live-2"), "{read:?}");
    assert!(!read.truncated && read.sequence >= seen, "{read:?}");
    let newest = pty.output_snapshot(4);
    assert!(newest.truncated && read.text.ends_with(&newest.text), "{newest:?}");

    pty.write_input(b"exit 7\r");
    eventually("the exit", || pty.phase() == TerminalPhase::Exited);
    let saved = read_history(&dir.path().join("history.log"), 1_000, 100_000);
    assert!(saved.starts_with("restored") && saved.contains("live-2"), "{saved}");
}

/// ts: bursty pty output reaches the renderer in few ordered messages and a bounded replay
#[test]
fn bursty_pty_output_arrives_in_order_with_a_bounded_replay() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut pty = ready_sh(dir.path(), "workspace-1", None);
    let (_, seen) = pty.output_since(0).expect("the prompt");
    pty.write_input(b"i=0; while [ $i -lt 5000 ]; do echo line $i; i=$((i+1)); done; echo END; exit\r");
    eventually("the exit", || pty.phase() == TerminalPhase::Exited);
    // The final output was there before the exit was.
    let (tail, total) = pty.output_since(seen).expect("output");
    assert_eq!(tail.chars().count(), aiden_terminal::pty::OUTPUT_TAIL_CHARS, "only the newest output is replayed");
    assert!(total - seen > 45_000, "every character was counted: {}", total - seen);
    let numbers: Vec<usize> =
        tail.lines().filter_map(|line| line.trim_end().strip_prefix("line ")?.parse().ok()).collect();
    assert_eq!(numbers.last(), Some(&4_999));
    assert!(numbers.len() > 500 && numbers.windows(2).all(|pair| pair[1] == pair[0] + 1));
    assert!(tail.contains("END"));
    assert_eq!(pty.output_since(total), None);
}

/// ts: concurrent terminal opens enforce the session cap before spawning
#[test]
fn the_session_cap_is_enforced_before_spawning() {
    let mut open = 0;
    let mut refused = Vec::new();
    for _ in 0..10 {
        match admit_terminal_session(open) {
            Ok(()) => open += 1,
            Err(message) => refused.push(message),
        }
    }
    assert_eq!((open, MAX_TERMINAL_SESSIONS), (8, 8));
    assert_eq!(refused, ["A maximum of 8 terminal sessions can be open at once."; 2]);
    assert_eq!(admit_terminal_session(open - 1), Ok(()), "closing one makes room");
}

/// ts: shellPids lists each open session's shell pid and drops it when the session closes
#[test]
fn each_open_session_knows_its_shell_pid_until_it_closes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut first = ready_sh(dir.path(), "workspace-a", None);
    let second = ready_sh(dir.path(), "workspace-b", None);
    assert_ne!(first.shell_pid(), second.shell_pid());
    first.write_input(b"echo pid=$$\r");
    let expected = format!("pid={}", first.shell_pid().expect("pid"));
    eventually("the shell's own pid", || shown(&first).contains(&expected));
    first.write_input(b"exit\r");
    eventually("the exit", || first.shell_pid().is_none());
    assert!(second.shell_pid().is_some());
}

// --- Managed worktree removal ----------------------------------------------------------------

/// ts: managed worktree removal waits for owned terminal exit and reports a stuck shell
#[test]
fn managed_worktree_removal_waits_for_owned_terminal_exit_and_reports_a_stuck_shell() {
    let sessions = WorkspaceSessions::new(Arc::new(|_| Ok(false)));
    let exit = Arc::new(ShellExit::default());
    sessions.track("managed-workspace", 4_242);
    sessions.exiting("managed-workspace", &exit);
    for _ in 0..2 {
        let stuck = sessions.wait_for_workspace("managed-workspace", Duration::from_millis(10));
        assert!(stuck.expect_err("still exiting").contains("terminal process is still exiting"));
    }
    let settled = Arc::new(AtomicBool::new(false));
    let waiter = {
        let (sessions, settled) = (sessions.clone(), Arc::clone(&settled));
        std::thread::spawn(move || {
            let result = sessions.wait_for_workspace("managed-workspace", Duration::from_secs(20));
            settled.store(true, Ordering::SeqCst);
            result
        })
    };
    pause(40);
    assert!(!settled.load(Ordering::SeqCst), "signalling the PTY is not proof that it exited");
    exit.settle();
    assert_eq!(waiter.join().expect("waiter"), Ok(()));
}

/// ts: managed worktree removal refuses a surviving job in the PTY session after shell exit
#[test]
fn managed_worktree_removal_refuses_a_surviving_job_after_shell_exit() {
    let answer: Arc<Mutex<Result<bool, String>>> = Arc::new(Mutex::new(Err("inventory unavailable".to_owned())));
    let audit: SessionAudit = {
        let answer = Arc::clone(&answer);
        Arc::new(move |shell| {
            assert_eq!(shell, 4_242);
            answer.lock().expect("answer").clone()
        })
    };
    let sessions = WorkspaceSessions::new(audit);
    sessions.track("managed-workspace", 4_242);
    sessions.forget_if_empty("managed-workspace", 4_242);
    let wait = || sessions.wait_for_workspace("managed-workspace", Duration::from_millis(10));
    assert!(wait().expect_err("unknown").contains("could not verify terminal jobs"));
    *answer.lock().expect("answer") = Ok(true);
    sessions.forget_if_empty("managed-workspace", 4_242);
    assert!(wait().expect_err("a job").contains("terminal job is still running"));
    *answer.lock().expect("answer") = Ok(false);
    assert_eq!(wait(), Ok(()));
}

/// ts: a shell that ignores hangup is killed so worktree removal can finish
#[test]
fn a_shell_that_ignores_hangup_is_killed_so_worktree_removal_can_finish() {
    let dir = tempfile::tempdir().expect("tempdir");
    let sessions = audited();
    let mut pty = ready_sh(dir.path(), "managed-workspace", Some(&sessions));
    pty.write_input(b"trap '' HUP; echo trapped-$((6 * 7))\r");
    eventually("the trap", || shown(&pty).contains("trapped-42"));
    let shell = pty.shell_pid().expect("pid");
    let clock = SystemClock::new();
    let began = clock.monotonic();
    drop(pty);
    assert!(session_alive(shell), "hanging up did not end it");
    assert_eq!(sessions.wait_for_workspace("managed-workspace", Duration::from_secs(20)), Ok(()));
    assert!(clock.monotonic() - began >= Duration::from_millis(KILL_GRACE_MS));
    assert!(!session_alive(shell));
}

/// ts: a shell that exits on hangup is never sent SIGKILL
#[test]
fn a_shell_that_exits_on_hangup_is_never_killed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let sessions = audited();
    let mut pty = ready_sh(dir.path(), "managed-workspace", Some(&sessions));
    pty.write_input(b"trap 'echo saved > hangup; exit' HUP; echo trapped-$((6 * 7))\r");
    eventually("the trap", || shown(&pty).contains("trapped-42"));
    let shell = pty.shell_pid().expect("pid");
    drop(pty);
    assert_eq!(sessions.wait_for_workspace("managed-workspace", Duration::from_secs(20)), Ok(()));
    // SIGKILL would have ended it before it could write this.
    assert_eq!(std::fs::read_to_string(dir.path().join("hangup")).expect("it handled the hang-up"), "saved\n");
    assert!(!session_alive(shell));
}

/// ts: an exited shell whose session is empty no longer blocks removal if its PID is reused
#[test]
fn an_exited_shell_whose_session_is_empty_no_longer_blocks_removal_if_its_pid_is_reused() {
    let reused = Arc::new(AtomicBool::new(false));
    let audits = Arc::new(AtomicUsize::new(0));
    let sessions = {
        let (reused, audits) = (Arc::clone(&reused), Arc::clone(&audits));
        WorkspaceSessions::new(Arc::new(move |_| {
            audits.fetch_add(1, Ordering::SeqCst);
            Ok(reused.load(Ordering::SeqCst))
        }))
    };
    let dir = tempfile::tempdir().expect("tempdir");
    let mut pty = ready_sh(dir.path(), "managed-workspace", Some(&sessions));
    pty.write_input(b"exit\r");
    eventually("the exited session's audit", || audits.load(Ordering::SeqCst) == 1);
    pause(50);
    reused.store(true, Ordering::SeqCst);
    drop(pty);
    assert_eq!(sessions.wait_for_workspace("managed-workspace", Duration::from_secs(20)), Ok(()));
}

// --- The foreground program ------------------------------------------------------------------

/// ts: the foreground name ignores the shell however the platform spells it
#[test]
fn the_foreground_name_ignores_the_shell_however_the_platform_spells_it() {
    for title in ["zsh", "-zsh", "/bin/zsh", ""] {
        assert_eq!(foreground_command_name(title, "/bin/zsh"), None, "{title}");
    }
    assert_eq!(foreground_command_name("/usr/bin/python3", "/bin/zsh").as_deref(), Some("python3"));
    assert_eq!(foreground_command_name("npm", "/bin/zsh").as_deref(), Some("npm"));
}

fn polls(readings: &[Option<&str>]) -> Vec<Option<String>> {
    let mut tracker = ForegroundTracker::default();
    let mut changes = Vec::new();
    for reading in readings {
        if tracker.observe(reading.map(str::to_owned)) {
            changes.push(tracker.shown().map(str::to_owned));
        }
    }
    changes
}

/// ts: a program in the foreground is reported once, and its end at once
#[test]
fn a_program_in_the_foreground_is_reported_once_and_its_end_at_once() {
    assert!(polls(&[None, None]).is_empty());
    assert_eq!(polls(&[None, Some("npm"), Some("npm"), Some("npm")]), [Some("npm".to_owned())]);
    assert_eq!(polls(&[Some("npm"), Some("npm"), None]), [Some("npm".to_owned()), None]);
}

/// ts: a prompt helper seen by only one poll never reaches the tab
#[test]
fn a_prompt_helper_seen_by_only_one_poll_never_reaches_the_tab() {
    assert!(polls(&[Some("git"), None, None, Some("starship"), Some("git"), None]).is_empty());
}

const SHELL: u32 = 4_242;

/// A terminal whose readings are scripted; waiting costs nothing.
#[derive(Default)]
struct Scripted {
    title: Option<&'static str>,
    /// The title once two states were read.
    later_title: Option<&'static str>,
    states: VecDeque<Option<ForegroundState>>,
    reads: usize,
    waits: Vec<Duration>,
    exits_while_waiting: bool,
    closes_on_read: Option<usize>,
    closed: bool,
}

impl CloseCheck for Scripted {
    fn foreground_name(&mut self) -> Option<String> {
        let title = if self.reads >= 2 { self.later_title.or(self.title) } else { self.title };
        foreground_command_name(title.unwrap_or("zsh"), "/bin/zsh")
    }
    fn state(&mut self) -> Option<ForegroundState> {
        self.reads += 1;
        self.closed |= self.closes_on_read == Some(self.reads);
        self.states.pop_front().flatten()
    }
    fn wait(&mut self, duration: Duration) -> bool {
        self.waits.push(duration);
        !self.exits_while_waiting
    }
    fn is_open(&self) -> bool {
        !self.closed
    }
}

const IDLE: ForegroundState = ForegroundState { group: SHELL, running: false, children: 0, cpu_ms: Some(10) };
const RUNNING: ForegroundState = ForegroundState { running: true, ..IDLE };
const CHILD: ForegroundState = ForegroundState { children: 1, ..IDLE };
const OTHER_GROUP: ForegroundState = ForegroundState { group: SHELL + 1, ..IDLE };

fn reading(states: &[Option<ForegroundState>]) -> Scripted {
    Scripted { states: states.iter().copied().collect(), ..Scripted::default() }
}

fn check(terminal: &mut Scripted, typed: bool) -> Option<String> {
    program_a_close_would_stop(terminal, SHELL, "zsh", typed)
}

/// ts: closing reads the foreground program fresh and only for its owner
#[test]
fn closing_reads_the_foreground_program_fresh() {
    let mut vim = Scripted { title: Some("vim"), ..Scripted::default() };
    assert_eq!(check(&mut vim, true).as_deref(), Some("vim"));
    assert_eq!(vim.reads, 0, "its name is proof enough");

    // For real: the poll has not seen the program yet, the close check does.
    let dir = tempfile::tempdir().expect("tempdir");
    let mut pty = ready_sh(dir.path(), "workspace-1", None);
    pty.write_input(INTERRUPTIBLE_SLEEP);
    eventually("the fresh reading", || pty.check_foreground_command_now().as_deref() == Some("sleep"));
    pty.write_input(b"\x03");
    eventually("the prompt again", || pty.check_foreground_command_now().is_none());
}

/// ts: closing notices a script that runs under the shell's own name
#[test]
fn closing_notices_a_script_that_runs_under_the_shells_own_name() {
    let mut script = reading(&[Some(OTHER_GROUP)]);
    assert_eq!(check(&mut script, true).as_deref(), Some("zsh"));
    assert_eq!((script.reads, script.waits.len()), (1, 0));
    assert_eq!(check(&mut reading(&[None]), true), None);
}

/// ts: a terminal nobody has typed in closes without asking while its shell starts
#[test]
fn a_terminal_nobody_has_typed_in_closes_without_asking_while_its_shell_starts() {
    let starting = [
        Some(ForegroundState { children: 1, ..RUNNING }),
        Some(ForegroundState { children: 1, cpu_ms: Some(60), ..RUNNING }),
    ];
    let mut untouched = reading(&starting);
    assert_eq!(check(&mut untouched, false), None);
    assert_eq!(untouched.reads, 1);
    // A program the startup files run in a group of its own still asks.
    assert_eq!(check(&mut reading(&[Some(OTHER_GROUP)]), false).as_deref(), Some("zsh"));
    // Once someone types, the same busy shell is their work.
    assert_eq!(check(&mut reading(&starting), true).as_deref(), Some("zsh"));

    // Answers the terminal sends to the shell's own queries are not typing.
    let dir = tempfile::tempdir().expect("tempdir");
    let startup = dir.path().join("startup");
    std::fs::write(
        &startup,
        "stty raw -echo; printf '\\033[6n'; dd bs=1 count=6 of=reply 2>/dev/null; stty sane; echo answered\n",
    )
    .expect("startup");
    let mut env = plain_env(dir.path());
    env.push(("ENV".to_owned(), startup.display().to_string()));
    let pty = sh_in(dir.path(), "workspace-1", &env, None);
    eventually("the startup files", || shown(&pty).contains("answered"));
    assert!(std::fs::read(dir.path().join("reply")).expect("reply").starts_with(b"\x1b["));
    assert!(!pty.has_typed());
}

/// ts: closing a shell busy in its own group looks again 100 ms later
#[test]
fn closing_a_shell_busy_in_its_own_group_looks_again_100_ms_later() {
    let mut busy = reading(&[Some(RUNNING), Some(RUNNING)]);
    assert_eq!(check(&mut busy, true).as_deref(), Some("zsh"));
    assert_eq!((busy.reads, busy.waits), (2, vec![Duration::from_millis(100)]));
    assert_eq!(FOREGROUND_CONFIRM_MS, 100);
    // A shell idle at its prompt reads the same twice and closes.
    assert_eq!(check(&mut reading(&[Some(IDLE), Some(IDLE)]), true), None);
}

/// ts: closing asks when the interval shows the shell doing work in its own group
#[test]
fn closing_asks_when_the_interval_shows_the_shell_doing_work_in_its_own_group() {
    let cpu = |cpu_ms| Some(ForegroundState { cpu_ms, ..IDLE });
    let cases = [
        ("a `$(...)` subshell still running", Some(IDLE), Some(CHILD), true),
        ("CPU time spent between readings", cpu(Some(10)), cpu(Some(12)), true),
        ("on a CPU or in a disk wait at the second reading", Some(IDLE), Some(RUNNING), true),
        ("a program that took the terminal meanwhile", Some(IDLE), Some(OTHER_GROUP), true),
        ("on a CPU for the first reading only", Some(RUNNING), Some(IDLE), false),
        ("a child at the first reading only", Some(CHILD), Some(IDLE), false),
        ("no second reading", Some(RUNNING), None, false),
        ("CPU time unknown", cpu(None), cpu(Some(50)), false),
    ];
    for (label, first, second, asks) in cases {
        assert_eq!(check(&mut reading(&[first, second]), true).is_some(), asks, "{label}");
    }

    // For real: a `$(...)` waits in the shell's own group.
    let dir = tempfile::tempdir().expect("tempdir");
    let mut pty = ready_sh(dir.path(), "workspace-1", None);
    pty.write_input(b"x=$(sleep 60)\r");
    eventually("the subshell", || pty.check_foreground_command_now().is_some());
}

/// ts: closing reports the program that holds the terminal after the wait
#[test]
fn closing_reports_the_program_that_holds_the_terminal_after_the_wait() {
    let mut terminal = reading(&[Some(RUNNING), Some(OTHER_GROUP)]);
    terminal.later_title = Some("vim");
    assert_eq!(check(&mut terminal, true).as_deref(), Some("vim"));
}

/// ts: a terminal that ends during the close check reads as idle
#[test]
fn a_terminal_that_ends_during_the_close_check_reads_as_idle() {
    // The shell exits while waiting: the second reading never runs.
    let mut exits = reading(&[Some(RUNNING), Some(RUNNING)]);
    exits.exits_while_waiting = true;
    assert_eq!(check(&mut exits, true), None);
    assert_eq!(exits.reads, 1);
    for read in [1, 2] {
        let mut closes = reading(&[Some(RUNNING), Some(RUNNING)]);
        closes.closes_on_read = Some(read);
        assert_eq!(check(&mut closes, true), None);
        assert_eq!(closes.reads, read);
    }
}

/// ts: ps output reads as the terminal's group, the shell's state, its live children and its CPU time
#[test]
fn ps_output_reads_as_group_state_live_children_and_cpu_time() {
    let table = [
        "  PID  PGID TPGID STAT      TIME",
        "    1     1     0 Ss     0:12.00",
        " 4242  4242  4242 Ss+    0:01.25",
        " 4300  4242  4242 R+     0:00.00",
        " 4400  4242 S+     0:00.00",
        " 4500  4242  4242 S+     0:00.00",
        " 4301  4242  4242 Z+     0:00.00",
        " 4302  4302  4242 S      0:00.00",
    ]
    .join("\n");
    assert_eq!(
        parse_foreground_state(&table, SHELL),
        Some(ForegroundState { group: 4_242, running: false, children: 3, cpu_ms: Some(1_250) })
    );
    let row = |rest: &str| parse_foreground_state(&format!(" 4242 4242 4242 {rest}"), SHELL);
    for (stat, running) in [("Us+ 0:00.10", true), ("D+ 00:00:01", true), ("R+ 00:00:01", true), ("I+ 00:00:01", false)]
    {
        assert_eq!(row(stat).map(|state| state.running), Some(running), "{stat}");
    }
    for (time, cpu_ms) in [("S+ 01:02:03", Some(3_723_000)), ("S+ 1-00:00:00", Some(86_400_000)), ("S+ ?", None)] {
        assert_eq!(row(time).map(|state| state.cpu_ms), Some(cpu_ms), "{time}");
    }
    for unknown in [" 4242 4242 0 S 0:00.00", " 4242 4242 -1 S 0:00.00", " 4243 4243 4243 S 0:00.00", ""] {
        assert_eq!(parse_foreground_state(unknown, SHELL), None, "{unknown}");
    }
}

const PROC_REST: &str = "S 1 4242 4242 34816 4242 4194304 1000 0 0 0 125 25 0 0 20 0 1 0 100 0 0";

/// ts: Linux /proc stat reads as the process's CPU time
#[test]
fn linux_proc_stat_reads_as_the_processs_cpu_time() {
    assert_eq!(parse_proc_stat_cpu_ms(&format!("4242 (zsh) {PROC_REST}")), Some(1_500));
    assert_eq!(parse_proc_stat_cpu_ms(&format!("4242 (my (odd) shell) {PROC_REST}")), Some(1_500));
    assert_eq!(parse_proc_stat_cpu_ms("4242 (zsh"), None);
    assert_eq!(parse_proc_stat_cpu_ms("4242 (zsh) S 1"), None);
}

struct FakeIo {
    linux: bool,
    ps: Option<&'static str>,
    stat: Result<String, i32>,
    stat_reads: Cell<usize>,
    asked: RefCell<Vec<u32>>,
}

impl ForegroundStateIo for FakeIo {
    fn is_linux(&self) -> bool {
        self.linux
    }
    fn ps(&self) -> Option<String> {
        self.ps.map(str::to_owned)
    }
    fn proc_stat(&self, pid: u32) -> io::Result<String> {
        self.stat_reads.set(self.stat_reads.get() + 1);
        self.asked.borrow_mut().push(pid);
        self.stat.clone().map_err(io::Error::from_raw_os_error)
    }
}

fn fake_io(linux: bool, ps: Option<&'static str>, stat: Result<String, i32>) -> FakeIo {
    FakeIo { linux, ps, stat, stat_reads: Cell::new(0), asked: RefCell::default() }
}

/// ts: the foreground state comes from ps, with Linux CPU time from /proc
#[test]
fn the_foreground_state_comes_from_ps_with_linux_cpu_time_from_proc() {
    const ROW: &str = " 4242  4242  4242 Ss+  00:00:01";
    const ENOENT: i32 = 2;
    const ESRCH: i32 = 3;
    const EACCES: i32 = 13;
    let stat = || Ok(format!("4242 (bash) {PROC_REST}"));
    let state = |cpu_ms| Some(ForegroundState { cpu_ms, ..IDLE });

    // macOS ps counts hundredths, so it answers alone.
    let mac = fake_io(false, Some(" 4242 4242 4242 S+ 0:00.50"), stat());
    assert_eq!(read_foreground_state(SHELL, &mac), state(Some(500)));
    assert_eq!(mac.stat_reads.get(), 0);
    let linux = fake_io(true, Some(ROW), stat());
    assert_eq!(read_foreground_state(SHELL, &linux), state(Some(1_500)));
    assert_eq!(*linux.asked.borrow(), [SHELL]);
    // An unreadable /proc leaves CPU time unknown; the rest of the reading stands.
    assert_eq!(read_foreground_state(SHELL, &fake_io(true, Some(ROW), Err(EACCES))), state(None));
    // A shell that exited after ps ran is gone: its stale reading must not say busy.
    for code in [ENOENT, ESRCH] {
        let gone = fake_io(true, Some(" 4242  4242  4242 R+  00:00:01"), Err(code));
        assert_eq!(read_foreground_state(SHELL, &gone), None);
    }
    // ps failed, or the shell is not in its table.
    assert_eq!(read_foreground_state(SHELL, &fake_io(true, None, stat())), None);
    assert_eq!(read_foreground_state(SHELL, &fake_io(true, Some(" 1 1 0 Ss 0:00.00"), stat())), None);
}

/// ts: the system ps answers for a process that is gone as unknown
#[test]
fn the_system_ps_answers_for_a_process_that_is_gone_as_unknown() {
    // A pid above any kernel's limit: the real ps runs and lists no such process.
    assert_eq!(read_foreground_state(i32::MAX.unsigned_abs(), &SystemForegroundIo), None);
}

/// ts: a closed PTY reads as idle instead of throwing
#[test]
fn a_closed_pty_reads_as_idle() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut pty = ready_sh(dir.path(), "workspace-1", None);
    pty.write_input(b"exit\r");
    eventually("the exit", || pty.phase() == TerminalPhase::Exited);
    assert_eq!(pty.check_foreground_command_now(), None);
}

/// ts: foregroundTimer pauses when no owner window is active and resumes/polls promptly on restore or write
/// rust-only: a case main added after this port (cc6c7e7e6a): foregroundTimer pauses when no owner window is active and resumes/polls promptly on restore or write
///
/// `pty/watch.rs` has the readings one by one.
#[test]
fn an_inactive_window_does_not_have_the_foreground_program_read() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut pty = ready_sh(dir.path(), "workspace-1", None);
    pty.set_window_active(false);
    pty.write_input(INTERRUPTIBLE_SLEEP);
    eventually("the program", || pty.check_foreground_command_now().as_deref() == Some("sleep"));
    pause(aiden_terminal::FOREGROUND_POLL_MS * 3 + 200);
    assert_eq!(pty.foreground_command(), None, "a program shows after two readings, and typing brought one");

    pty.set_window_active(true);
    eventually("the tab's program", || pty.foreground_command().as_deref() == Some("sleep"));

    pty.set_window_active(false);
    pty.write_input(b"\x03");
    pty.write_input(b"exit\r");
    eventually("the exit", || pty.phase() == TerminalPhase::Exited);
    assert_eq!(pty.foreground_command(), None);
}

/// ts: an exited shell stops being polled
#[test]
fn an_exited_shell_stops_being_polled() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut pty = ready_sh(dir.path(), "workspace-1", None);
    pty.write_input(INTERRUPTIBLE_SLEEP);
    eventually("the tab's program", || pty.foreground_command().as_deref() == Some("sleep"));
    // The shell goes; its program, which ignores nothing, goes with it.
    pty.write_input(b"\x03");
    pty.write_input(b"exit\r");
    eventually("the exit", || pty.phase() == TerminalPhase::Exited);
    assert_eq!(pty.foreground_command(), None);
    let revision = pty.revision();
    pause(aiden_terminal::FOREGROUND_POLL_MS * 2 + 200);
    assert_eq!((pty.revision(), pty.foreground_command()), (revision, None));
}
