//! How `aiden serve` ends (`serveOwned`'s `finally` in packages/cli/src/serve.ts, and the signal
//! handling in serve-command.ts).
//!
//! Every surface stops at the same time. Chats come first in the join, so their intake closes
//! before another surface lets go of anything. Main waits for each one for as long as it takes;
//! here each has a deadline, so one that hangs costs its own work and not everyone's:
//! `aiden serve stop` kills the server after [`crate::serve_lifetime::DEFAULT_STOP_TIMEOUT`].
//! What is still saved is waited for first, then the rest is left behind and named.

use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::Duration;

use aiden_remote_server::server::RemoteRuntime;
use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio_util::sync::CancellationToken;

use crate::daemon_turns::DaemonChats;
use crate::serve_startup::{CliBots, CliRemote, CliScheduler, OutputSink};

/// Background subagents get 3 s of this, then the replies are cut short and saved.
pub(crate) const CHATS: Duration = Duration::from_secs(8);
const BOTS: Duration = Duration::from_secs(6);
/// Remote waits for the chats, so that phones hear how their replies ended, and then saves the streams.
const REMOTE: Duration = CHATS.saturating_add(Duration::from_millis(1_500));
/// The runs get 5 s of this (`stopAndSettle`), then the connectors close.
const SCHEDULER: Duration = Duration::from_secs(7);
/// Commands a client already sent.
const COMMANDS: Duration = Duration::from_millis(1_500);
/// The control socket takes no more commands by now.
const CONTROL_SOCKET: Duration = Duration::from_secs(1);
/// Hooks that run in the background get 2 s of this, then what they changed is saved.
const HOOKS: Duration = Duration::from_secs(3);
/// The run's usage data and a crash report have shorter limits of their own.
const USAGE_DATA: Duration = Duration::from_millis(2_500);
/// It was told to end together with everything above.
const PAIRING_CODE: Duration = Duration::from_millis(500);
/// Work on its own threads that nothing above waits for.
const LEFTOVERS: Duration = Duration::from_secs(1);
/// A stop that outlives every deadline above ends here, before `aiden serve stop` kills it.
const CEILING: Duration = Duration::from_secs(14);

/// What serves turns while the server runs.
pub(crate) struct Surfaces<'a> {
    pub(crate) chats: &'a DaemonChats,
    pub(crate) bots: &'a CliBots,
    pub(crate) remote: Option<&'a CliRemote>,
    pub(crate) scheduler: &'a CliScheduler,
}

impl Surfaces<'_> {
    /// Stops every surface. One that misses its deadline is named on stderr and left behind.
    pub(crate) async fn stop(self, stderr: &OutputSink) {
        let Self { chats, bots, remote, scheduler } = self;
        let remote = async {
            if let Some(remote) = remote {
                remote.stop().await;
            }
        };
        tokio::join!(
            within("chats", CHATS, stderr, chats.stop()),
            within("Bots", BOTS, stderr, bots.stop()),
            within("Aiden Remote", REMOTE, stderr, remote),
            within("scheduled tasks", SCHEDULER, stderr, scheduler.stop_and_settle()),
        );
    }
}

/// The first part of Remote's stop, in the order of `stop` in packages/cli/src/remote.ts: outside
/// apps can start nothing more, then `quiet` ends the phones' alerts and hints, then the replies end.
/// `quiet` runs also when an app's connection does not close in time. Replies that do not end in
/// time are named by whoever stops the chats themselves.
pub(crate) async fn end_replies(
    apps: impl Future<Output = ()>,
    quiet: impl FnOnce(),
    replies: impl Future<Output = ()>,
) {
    let deadline = tokio::time::Instant::now() + CHATS;
    drop(tokio::time::timeout_at(deadline, apps).await);
    quiet();
    drop(tokio::time::timeout_at(deadline, replies).await);
}

/// Waits for the commands clients already sent.
pub(crate) async fn settle_commands(commands: impl Future<Output = ()>, stderr: &OutputSink) {
    within("commands still running", COMMANDS, stderr, commands).await;
}

/// The last part of a stop: nobody is served any more. All at the same time.
pub(crate) async fn finish(
    control_socket: impl Future<Output = ()>,
    hooks: impl Future<Output = ()>,
    usage_data: impl Future<Output = ()>,
    stderr: &OutputSink,
) {
    tokio::join!(
        within("the control socket", CONTROL_SOCKET, stderr, control_socket),
        within("hooks", HOOKS, stderr, hooks),
        within("usage data", USAGE_DATA, stderr, usage_data),
    );
}

/// What `aiden serve` itself still does once the server ended.
pub(crate) async fn finish_command(
    pairing_code: impl Future<Output = ()>,
    usage_data: impl Future<Output = ()>,
    stderr: &OutputSink,
) {
    within("the pairing code", PAIRING_CODE, stderr, pairing_code).await;
    within("usage data", USAGE_DATA, stderr, usage_data).await;
}

/// Ends the runtime of a server that stopped; `exit` ends the process when that takes too long. A runtime
/// waits for blocking work as it ends, a save for one, and would wait for ever for a piece that never ends.
pub(crate) fn end_runtime(started: RemoteRuntime, exit: impl FnOnce()) {
    if !runtime_ended(started, LEFTOVERS) {
        eprintln!("aiden: Stopping did not wait any longer for work that still runs.");
        exit();
    }
}

fn runtime_ended(started: RemoteRuntime, budget: Duration) -> bool {
    let (ends, ended) = mpsc::channel::<()>();
    std::thread::spawn(move || {
        drop(started);
        drop(ends);
    });
    ended.recv_timeout(budget) == Err(mpsc::RecvTimeoutError::Disconnected)
}

/// What a stop waits for now, so that the ceiling can name it.
static WAITS_FOR: Mutex<Vec<Arc<str>>> = Mutex::new(Vec::new());

fn waits_for() -> MutexGuard<'static, Vec<Arc<str>>> {
    WAITS_FOR.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One entry of [`WAITS_FOR`]. It goes when the wait is over, however it ends.
struct Waiting(Arc<str>);

impl Waiting {
    fn new(what: &str) -> Self {
        let what: Arc<str> = what.into();
        waits_for().push(Arc::clone(&what));
        Self(what)
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        waits_for().retain(|what| !Arc::ptr_eq(what, &self.0));
    }
}

fn ended_at_the_ceiling() -> String {
    let named = waits_for().join(", ");
    let named = if named.is_empty() { "work that still runs".to_owned() } else { named };
    format!("aiden: Stopping took too long, so Aiden ended without waiting for: {named}.")
}

async fn within(what: &str, budget: Duration, stderr: &OutputSink, stopping: impl Future<Output = ()>) {
    let _waiting = Waiting::new(what);
    if tokio::time::timeout(budget, stopping).await.is_err() {
        stderr(&format!("aiden: Stopping did not wait any longer for {what}.\n"));
    }
}

/// Listens for SIGINT, SIGTERM and SIGHUP until the returned task is aborted. The first one stops
/// the server in order; a second one ends a stop that is not finishing. A stop for another reason, as when
/// the server could not start, has the same ceiling.
pub(crate) fn stop_on_signals(shutdown: CancellationToken) -> tokio::task::JoinHandle<()> {
    let mut signals =
        [SignalKind::interrupt(), SignalKind::terminate(), SignalKind::hangup()].map(|kind| signal(kind).ok());
    tokio::spawn(async move {
        tokio::select! {
            () = next(&mut signals) => shutdown.cancel(),
            () = shutdown.cancelled() => {}
        }
        end_at_the_ceiling();
        next(&mut signals).await;
        force_quit();
    })
}

async fn next(signals: &mut [Option<Signal>; 3]) {
    async fn heard(signal: &mut Option<Signal>) {
        match signal {
            Some(signal) => drop(signal.recv().await),
            None => std::future::pending().await,
        }
    }
    let [interrupt, terminate, hangup] = signals;
    tokio::select! {
        () = heard(interrupt) => {}
        () = heard(terminate) => {}
        () = heard(hangup) => {}
    }
}

/// On its own thread: a runtime that hangs, or that waits for a blocked thread as it closes, must
/// not keep the process.
fn end_at_the_ceiling() {
    std::thread::spawn(|| {
        // Nothing is ever sent: this only waits.
        let (_kept, never) = mpsc::channel::<()>();
        never.recv_timeout(CEILING).ok();
        eprintln!("{}", ended_at_the_ceiling());
        force_quit();
    });
}

/// Ends the process now, and the commands it still runs with it.
fn force_quit() -> ! {
    aiden_tools::running_groups::kill_running_groups();
    std::process::exit(130)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_surface_that_hangs_is_named_and_does_not_hold_up_the_others() {
        let said = Arc::new(Mutex::new(String::new()));
        let heard = Arc::clone(&said);
        let stderr: OutputSink = Arc::new(move |text: &str| heard.lock().unwrap().push_str(text));
        let started = tokio::time::Instant::now();
        let finished = AtomicBool::new(false);
        tokio::join!(within("chats", CHATS, &stderr, std::future::pending()), async {
            within("Bots", BOTS, &stderr, tokio::time::sleep(Duration::from_secs(1))).await;
            finished.store(true, Ordering::SeqCst);
            assert_eq!(started.elapsed(), Duration::from_secs(1));
        });
        assert!(finished.load(Ordering::SeqCst));
        assert_eq!(started.elapsed(), CHATS);
        assert_eq!(*said.lock().unwrap(), "aiden: Stopping did not wait any longer for chats.\n");
    }

    /// Main's order in packages/cli/src/remote.ts:883-893; the deadline is this port's own.
    #[tokio::test(start_paused = true)]
    async fn phones_are_told_nothing_more_before_the_replies_end_even_if_an_app_does_not_close() {
        let steps = Mutex::new(Vec::new());
        let step = |name| steps.lock().unwrap().push(name);
        end_replies(async { step("apps") }, || step("quiet"), async { step("replies") }).await;
        assert_eq!(std::mem::take(&mut *steps.lock().unwrap()), ["apps", "quiet", "replies"]);

        let started = tokio::time::Instant::now();
        end_replies(std::future::pending(), || step("quiet"), std::future::pending()).await;
        assert_eq!(*steps.lock().unwrap(), ["quiet"]);
        assert_eq!(started.elapsed(), CHATS, "one limit for both");
    }

    /// rust-only: main has no limit on these; without one, one that hangs keeps `aiden serve` for ever.
    #[tokio::test(start_paused = true)]
    async fn the_last_steps_end_and_are_named_when_none_of_them_does() {
        let said = Arc::new(Mutex::new(String::new()));
        let heard = Arc::clone(&said);
        let stderr: OutputSink = Arc::new(move |text: &str| heard.lock().unwrap().push_str(text));
        let started = tokio::time::Instant::now();
        let never = std::future::pending::<()>;
        finish(never(), never(), never(), &stderr).await;
        assert_eq!(started.elapsed(), HOOKS, "all at the same time");
        finish_command(never(), async {}, &stderr).await;
        let line = |what: &str| format!("aiden: Stopping did not wait any longer for {what}.\n");
        let steps = ["the control socket", "usage data", "hooks", "the pairing code"];
        assert_eq!(*said.lock().unwrap(), steps.map(line).concat());
    }

    #[tokio::test(start_paused = true)]
    async fn the_ceiling_names_what_the_stop_still_waits_for() {
        let stderr: OutputSink = Arc::new(|_: &str| {});
        let step = "a step of this test";
        let said = tokio::select! {
            () = within(step, CHATS, &stderr, std::future::pending()) => unreachable!("it never ends"),
            said = async {
                tokio::time::sleep(Duration::from_secs(1)).await;
                ended_at_the_ceiling()
            } => said,
        };
        assert!(said.contains(step), "{said}");
        assert!(!ended_at_the_ceiling().contains(step), "it no longer waits");
    }

    /// rust-only: blocking work that never ends does not keep the process, and work that ends in time is
    /// waited for.
    #[test]
    fn a_runtime_with_work_that_never_ends_is_left_behind() {
        let (_kept, never) = mpsc::channel::<()>();
        let started = RemoteRuntime::default();
        drop(started.get().unwrap().spawn_blocking(move || never.recv()));
        let left = AtomicBool::new(false);
        end_runtime(started, || left.store(true, Ordering::SeqCst));
        assert!(left.load(Ordering::SeqCst));

        let saved = Arc::new(AtomicBool::new(false));
        let saving = Arc::clone(&saved);
        let started = RemoteRuntime::default();
        let (begun, saves) = mpsc::channel();
        let save = move || {
            begun.send(()).unwrap();
            std::thread::yield_now();
            saving.store(true, Ordering::SeqCst);
        };
        drop(started.get().unwrap().spawn_blocking(save));
        saves.recv().unwrap();
        assert!(runtime_ended(started, Duration::from_secs(20)));
        assert!(saved.load(Ordering::SeqCst), "a save that began was cut off");
    }

    #[test]
    fn a_full_stop_fits_before_serve_stop_kills_the_server() {
        let longest = [CHATS, BOTS, REMOTE, SCHEDULER].into_iter().max().unwrap();
        let last = [CONTROL_SOCKET, HOOKS, USAGE_DATA].into_iter().max().unwrap();
        assert!(longest + COMMANDS + last <= CEILING, "hooks and analytics still get their turn");
        assert!(CEILING < crate::serve_lifetime::DEFAULT_STOP_TIMEOUT);
    }
}
