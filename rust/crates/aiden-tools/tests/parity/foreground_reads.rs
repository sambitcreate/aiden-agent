//! port-of: main/services/coding-tools.test.ts
//!
//! The pool that file reads wait in, and the v0.75 cases for `foreground-read-scope.ts` (#1171):
//! file and image reads stop after their time, wait for a place, and one stuck read holds up only
//! its own owner. The TS cases mock `fs.promises.open`; here `ReadScope::before_read` holds the
//! read, or a named pipe nobody writes to, which is a file that really does not open. The titles
//! after "v0.75:" are main's; that file is older on this branch, so they are not `/// ts:` yet.

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

use aiden_approvals::coordinator::AbortSignal;
use aiden_core::spawn_lock::SpawnLocked as _;
use aiden_core::{Clock as _, SystemClock};
use aiden_json::json;
use aiden_tools::coding::{CodingToolsOptions, build_coding_tools};
use aiden_tools::foreground::{
    FOREGROUND_LIMIT, FOREGROUND_STALLED, ForegroundOperationError, ForegroundReadCleanupError,
    ForegroundReadOperations, READ_FILE_TIMEOUT, ReadScope, close_foreground_resource,
};
use aiden_tools::seam::{ToolCall, ToolError, ToolSpec};
use aiden_tools::share_image::{ShareImageOptions, share_image_tool};
use aiden_tools::subagent_coding::{SubagentCodingObserver, SubagentToolName, build_subagent_coding_tools};

#[derive(Default)]
struct Gate(Mutex<bool>, Condvar);

impl Gate {
    fn new() -> Arc<Self> {
        Arc::default()
    }

    fn wait(&self) {
        let (guard, timeout) =
            self.1.wait_timeout_while(self.0.lock().unwrap(), Duration::from_secs(20), |open| !*open).unwrap();
        drop(guard);
        assert!(!timeout.timed_out(), "the gate never opened");
    }

    fn open(&self) {
        *self.0.lock().unwrap() = true;
        self.1.notify_all();
    }
}

fn wait_for(what: &str, condition: impl Fn() -> bool) {
    let clock = SystemClock::new();
    let end = clock.monotonic() + Duration::from_secs(20);
    while !condition() {
        assert!(clock.monotonic() < end, "{what}");
        std::thread::yield_now();
    }
}

type Outcome = Result<String, ToolError>;

fn answer(pool: &ForegroundReadOperations, owner: &str, text: &'static str) -> Outcome {
    pool.clone().for_owner(Some(owner)).run(
        None,
        Some(Duration::from_secs(20)),
        move |_| Ok(text.to_owned()),
        || Ok("timeout".to_owned()),
    )
}

/// A call that runs until `release` opens.
fn held(
    pool: &ForegroundReadOperations,
    owner: &str,
    signal: Option<&AbortSignal>,
    release: &Arc<Gate>,
    text: &'static str,
) -> (JoinHandle<Outcome>, Arc<Gate>) {
    let (pool, signal, release) = (pool.clone().for_owner(Some(owner)), signal.cloned(), Arc::clone(release));
    let started = Gate::new();
    let entered = Arc::clone(&started);
    let call = std::thread::spawn(move || {
        pool.run(
            signal.as_ref(),
            None,
            move |_| {
                entered.open();
                release.wait();
                Ok(text.to_owned())
            },
            || Ok("timeout".to_owned()),
        )
    });
    (call, started)
}

fn tool(root: &Path, reads: ReadScope) -> ToolSpec {
    let mut options = CodingToolsOptions::new(Vec::new(), Arc::new(aiden_core::SystemClock::new()));
    options.reads = reads;
    build_coding_tools(root, options).into_iter().find(|tool| tool.name == "read_file").unwrap()
}

fn read(tool: &ToolSpec, path: &str, signal: Option<&AbortSignal>) -> Outcome {
    tool.call(&ToolCall::new("read", json!({ "path": path })), signal)
        .map(|result| result.first_text().unwrap_or_default().to_owned())
}

/// ts: foreground operation admission remains bounded through repeated cancellation and late cleanup
#[test]
fn foreground_operation_admission_remains_bounded_through_repeated_cancellation_and_late_cleanup() {
    let pool = ForegroundReadOperations::new(2);
    let pending = (0..2).map(|_| Gate::new()).collect::<Vec<_>>();
    let cleaning = (0..2).map(|_| Gate::new()).collect::<Vec<_>>();
    let cleanup = (0..2).map(|_| Gate::new()).collect::<Vec<_>>();
    let completed = (0..2).map(|_| Gate::new()).collect::<Vec<_>>();
    let started = (0..2).map(|_| Gate::new()).collect::<Vec<_>>();
    let controllers = (0..2).map(|_| AbortSignal::new()).collect::<Vec<_>>();
    let calls = (0..2)
        .map(|index| {
            let pool = pool.clone();
            let (pending, cleaning, cleanup, completed, started) = (
                Arc::clone(&pending[index]),
                Arc::clone(&cleaning[index]),
                Arc::clone(&cleanup[index]),
                Arc::clone(&completed[index]),
                Arc::clone(&started[index]),
            );
            let signal = controllers[index].clone();
            std::thread::spawn(move || {
                pool.run(
                    Some(&signal),
                    None,
                    move |run| {
                        started.open();
                        pending.wait();
                        if run.aborted() {
                            // The caller was cancelled while the read was pending.
                            cleaning.open();
                            cleanup.wait();
                            completed.open();
                            return Err(ToolError { message: "cancelled".to_owned(), aborted: true }.into());
                        }
                        Ok("unexpected".to_owned())
                    },
                    || Ok("deadline".to_owned()),
                )
            })
        })
        .collect::<Vec<_>>();
    for gate in &started {
        gate.wait();
    }
    for controller in &controllers {
        controller.abort();
    }
    for call in calls {
        let error = call.join().unwrap().unwrap_err();
        assert!(
            error.message.contains("cancelled") || error.message.contains("Filesystem operation cancelled"),
            "{}",
            error.message
        );
    }
    // Both places are still held, so the next call waits.
    let queued_started = Arc::new(AtomicUsize::new(0));
    let queued = {
        let (pool, started) = (pool.clone(), Arc::clone(&queued_started));
        std::thread::spawn(move || {
            pool.run(
                None,
                None,
                move |_| {
                    started.fetch_add(1, Ordering::SeqCst);
                    Ok("recovered".to_owned())
                },
                || Ok("deadline".to_owned()),
            )
        })
    };
    wait_for("the call waits", || pool.waiting() == 1);
    // Stop ends a waiting call at once, and it never starts.
    let waiter = AbortSignal::new();
    let cancelled = {
        let (pool, signal) = (pool.clone(), waiter.clone());
        std::thread::spawn(move || {
            pool.run(
                Some(&signal),
                None,
                |_| -> Result<String, ForegroundOperationError> { panic!("a cancelled waiter started") },
                || Ok("deadline".to_owned()),
            )
        })
    };
    wait_for("the call waits", || pool.waiting() == 2);
    waiter.abort();
    assert!(cancelled.join().unwrap().unwrap_err().aborted);
    assert_eq!(pool.waiting(), 1);
    assert_eq!(queued_started.load(Ordering::SeqCst), 0, "pending cancellation retains admission");
    pending[0].open();
    pending[1].open();
    for gate in &cleaning {
        gate.wait();
    }
    assert_eq!((pool.waiting(), queued_started.load(Ordering::SeqCst)), (1, 0), "cleanup retains admission");
    for gate in &cleanup {
        gate.open();
    }
    for gate in &completed {
        gate.wait();
    }
    assert_eq!(queued.join().unwrap().unwrap(), "recovered");
    wait_for("every place is free", || pool.active() == 0);
}

/// ts: foreground cleanup failures quarantine admission and undefined failures still reject
#[test]
fn foreground_cleanup_failures_quarantine_admission_and_undefined_failures_still_reject() {
    let pool = ForegroundReadOperations::new(1);
    let error = pool
        .run(
            None,
            None,
            |_| -> Result<(), ForegroundOperationError> {
                close_foreground_resource(|| Err(std::io::Error::other("close failed")))?;
                Ok(())
            },
            || Ok(()),
        )
        .unwrap_err();
    assert!(error.message.contains("Filesystem cleanup failed"), "{}", error.message);
    let error = pool.run(None, None, |_| Ok("unused".to_owned()), || Ok("timeout".to_owned())).unwrap_err();
    assert!(error.message.contains("operations are busy"), "{}", error.message);
    // A plain failure (the TS test throws `undefined`) rejects and releases the slot.
    let fresh = ForegroundReadOperations::new(1);
    let failed = fresh.run(
        None,
        None,
        |_| -> Result<&str, ForegroundOperationError> { Err(ForegroundReadCleanupError::new("undefined").into()) },
        || Ok("timeout"),
    );
    assert!(failed.is_err());
    // A plain tool failure releases capacity.
    let fresh = ForegroundReadOperations::new(1);
    let failed = fresh.run(
        None,
        None,
        |_| -> Result<String, ForegroundOperationError> {
            Err(ToolError { message: String::new(), aborted: false }.into())
        },
        || Ok("timeout".to_owned()),
    );
    assert!(failed.is_err());
    assert_eq!(fresh.run(None, None, |_| Ok("ok".to_owned()), || Ok("timeout".to_owned())).unwrap(), "ok");
}

/// v0.75: ForegroundReadOperations queues 12 concurrent reads cleanly with bounded peak concurrency and immediate abort-while-queued
#[test]
fn foreground_reads_queue_twelve_concurrent_reads_with_bounded_peak_concurrency() {
    let pool = ForegroundReadOperations::new(4);
    let (active, peak) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let release = Gate::new();
    let calls: Vec<_> = (0..12)
        .map(|index| {
            let (pool, active, peak, release) =
                (pool.clone(), Arc::clone(&active), Arc::clone(&peak), Arc::clone(&release));
            std::thread::spawn(move || {
                pool.run(
                    None,
                    None,
                    move |_| {
                        peak.fetch_max(active.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                        release.wait();
                        active.fetch_sub(1, Ordering::SeqCst);
                        Ok(index)
                    },
                    || Ok(-1),
                )
            })
        })
        .collect();
    wait_for("four run and eight wait", || active.load(Ordering::SeqCst) == 4 && pool.waiting() == 8);
    release.open();
    let results: Vec<i32> = calls.into_iter().map(|call| call.join().unwrap().unwrap()).collect();
    assert_eq!(results, (0..12).collect::<Vec<_>>());
    assert_eq!(peak.load(Ordering::SeqCst), 4);

    // Two chats read twelve files at once through the real tool, with fewer places than files.
    let dir = tempfile::tempdir().unwrap();
    for index in 0..12 {
        fs::write(dir.path().join(format!("f{index}.txt")), format!("content-{index}")).unwrap();
    }
    let pool = ForegroundReadOperations::new(2);
    let calls: Vec<_> = (0..12)
        .map(|index| {
            let owner = if index % 2 == 0 { "chat:a" } else { "chat:b" };
            let tool = tool(dir.path(), ReadScope { pool: Some(pool.clone()), ..ReadScope::owned_by(owner) });
            std::thread::spawn(move || read(&tool, &format!("f{index}.txt"), None).unwrap())
        })
        .collect();
    for (index, call) in calls.into_iter().enumerate() {
        assert_eq!(call.join().unwrap(), format!("content-{index}"));
    }
    assert_eq!((pool.active(), pool.waiting()), (0, 0));
}

/// rust-only: places go to the calls that waited longest, and the time limit runs while they wait
#[test]
fn waiting_reads_are_served_in_order_and_time_out_in_the_queue() {
    let pool = ForegroundReadOperations::new(1);
    let release = Gate::new();
    let (first, started) = held(&pool, "chat:first", None, &release, "first");
    started.wait();
    let order = Arc::new(Mutex::new(Vec::new()));
    let calls: Vec<_> = (0..3)
        .map(|index| {
            let (waiting, order) = (pool.clone(), Arc::clone(&order));
            let call = std::thread::spawn(move || {
                waiting.run(
                    None,
                    None,
                    move |_| {
                        order.lock().unwrap().push(index);
                        Ok(())
                    },
                    || Ok(()),
                )
            });
            wait_for("the call joined the queue", || pool.waiting() == index + 1);
            call
        })
        .collect();
    let late = pool.run(
        None,
        Some(Duration::from_millis(20)),
        |_| -> Result<(), ForegroundOperationError> { panic!("a call past its time started") },
        || Err(ToolError::new("too late")),
    );
    assert_eq!(late.unwrap_err().message, "too late");
    assert_eq!(pool.waiting(), 3);
    release.open();
    assert_eq!(first.join().unwrap().unwrap(), "first");
    for call in calls {
        call.join().unwrap().unwrap();
    }
    assert_eq!(*order.lock().unwrap(), [0, 1, 2]);
}

/// v0.75: ForegroundReadOperations fences stalled owners, isolates other owners, and retains fence on cleanup error
#[test]
fn foreground_reads_fence_stalled_owners_and_retain_the_fence_on_a_cleanup_error() {
    let pool = ForegroundReadOperations::new(2);
    let stuck = Gate::new();
    let hold = Arc::clone(&stuck);
    let timed_out = pool.clone().for_owner(Some("bot:a")).run(
        None,
        Some(Duration::from_millis(25)),
        move |_| {
            hold.wait();
            Ok("late".to_owned())
        },
        || Err(ToolError::new("Timed out reading file")),
    );
    assert_eq!(timed_out.unwrap_err().message, "Timed out reading file");
    assert_eq!(answer(&pool, "bot:a", "unused").unwrap_err().message, FOREGROUND_STALLED);
    assert_eq!(answer(&pool, "bot:b", "ok-b").unwrap(), "ok-b", "another owner reads on");
    stuck.open();
    wait_for("the stuck read gave its place back", || pool.active() == 0);
    assert_eq!(answer(&pool, "bot:a", "recovered-a").unwrap(), "recovered-a");

    // A failed close keeps both the place and the owner's fence.
    let (cleanup, started) = (Gate::new(), Gate::new());
    let stop = AbortSignal::new();
    let call = {
        let (pool, stop) = (pool.clone().for_owner(Some("bot:leak")), stop.clone());
        let (cleanup, started) = (Arc::clone(&cleanup), Arc::clone(&started));
        std::thread::spawn(move || {
            pool.run(
                Some(&stop),
                None,
                move |_| {
                    started.open();
                    cleanup.wait();
                    close_foreground_resource(|| Err(std::io::Error::other("EBADF")))?;
                    Ok(())
                },
                || Ok(()),
            )
        })
    };
    started.wait();
    stop.abort();
    assert!(call.join().unwrap().unwrap_err().aborted);
    cleanup.open();
    assert_eq!(answer(&pool, "bot:leak", "unused").unwrap_err().message, FOREGROUND_STALLED);

    // One of two places is left: a second caller waits for it.
    let release = Gate::new();
    let (first, started) = held(&pool, "bot:other-1", None, &release, "held");
    started.wait();
    let second = {
        let pool = pool.clone();
        std::thread::spawn(move || answer(&pool, "bot:other-2", "other-2-ok"))
    };
    wait_for("the second owner waits", || pool.waiting() == 1);
    release.open();
    assert_eq!(first.join().unwrap().unwrap(), "held");
    assert_eq!(second.join().unwrap().unwrap(), "other-2-ok");
    assert_eq!(pool.active(), 1, "the leaked place stays taken");
}

/// rust-only: a waiting call checks its owner again when its turn comes, and failed closes on every
/// place refuse the calls that wait (foreground-read-scope.ts `start` and `rejectAllWaitersBusy`)
#[test]
fn waiting_reads_are_refused_when_their_owner_stalls_or_every_place_is_lost() {
    let pool = ForegroundReadOperations::new(2);
    let (stuck, other) = (Gate::new(), Gate::new());
    let stop = AbortSignal::new();
    let (first, started) = held(&pool, "chat:a", Some(&stop), &stuck, "first");
    started.wait();
    let (second, started) = held(&pool, "chat:b", None, &other, "second");
    started.wait();
    let waiting = {
        let pool = pool.clone();
        std::thread::spawn(move || answer(&pool, "chat:a", "unused"))
    };
    wait_for("the same chat waits", || pool.waiting() == 1);
    stop.abort();
    assert!(first.join().unwrap().unwrap_err().aborted);
    other.open();
    second.join().unwrap().unwrap();
    assert_eq!(waiting.join().unwrap().unwrap_err().message, FOREGROUND_STALLED);
    stuck.open();
    wait_for("both places are free", || pool.active() == 0);

    let pool = ForegroundReadOperations::new(1);
    let fail = Gate::new();
    let started = Gate::new();
    let failing = {
        let (pool, fail, started) = (pool.clone(), Arc::clone(&fail), Arc::clone(&started));
        std::thread::spawn(move || {
            pool.run(
                None,
                None,
                move |_| {
                    started.open();
                    fail.wait();
                    close_foreground_resource(|| Err(std::io::Error::other("EBADF")))?;
                    Ok(())
                },
                || Ok(()),
            )
        })
    };
    started.wait();
    let waiting = {
        let pool = pool.clone();
        std::thread::spawn(move || answer(&pool, "chat:c", "unused"))
    };
    wait_for("a call waits", || pool.waiting() == 1);
    fail.open();
    assert!(failing.join().unwrap().is_err());
    assert!(waiting.join().unwrap().unwrap_err().message.contains("operations are busy"));
}

/// v0.75: ForegroundReadOperations does not fence an owner when a queued read is aborted before starting
#[test]
fn a_read_cancelled_while_it_waits_does_not_fence_its_owner() {
    let pool = ForegroundReadOperations::new(1);
    let release = Gate::new();
    let (active, started) = held(&pool, "chat:other", None, &release, "first");
    started.wait();
    let stop = AbortSignal::new();
    let (queued, never) = held(&pool, "chat:queued", Some(&stop), &release, "never-started");
    wait_for("the read waits", || pool.waiting() == 1);
    stop.abort();
    assert!(queued.join().unwrap().unwrap_err().aborted);
    assert!(!*never.0.lock().unwrap());
    release.open();
    assert_eq!(active.join().unwrap().unwrap(), "first");
    assert_eq!(answer(&pool, "chat:queued", "ok-after-queued-abort").unwrap(), "ok-after-queued-abort");
}

fn helper(root: &Path, reads: ReadScope) -> ToolSpec {
    build_subagent_coding_tools(root, &[SubagentToolName::ReadFile], SubagentCodingObserver::default(), reads)
        .unwrap()
        .remove(0)
}

fn make_pipe(path: &Path) {
    let made = std::process::Command::new("mkfifo").arg(path).status_locked().unwrap();
    assert!(made.success());
}

/// Opens a named pipe nobody writes to, as `cat` would: that open does not return.
fn open_pipe(pipe: &Path) -> Arc<dyn Fn() + Send + Sync> {
    let pipe = pipe.to_owned();
    Arc::new(move || drop(fs::File::open(&pipe)))
}

/// v0.75: parent and subagent read_file enforce read timeout, Stop abort, FD cleanup, and cross-owner isolation
#[test]
fn parent_and_subagent_read_file_stop_after_their_time_and_hold_up_only_their_owner() {
    assert_eq!((READ_FILE_TIMEOUT, FOREGROUND_LIMIT), (Duration::from_secs(60), 16));
    let (held_dir, other_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (dir, other) = (held_dir.path().canonicalize().unwrap(), other_dir.path().canonicalize().unwrap());
    fs::write(dir.join("stalled.txt"), "from-a").unwrap();
    fs::write(other.join("healthy.txt"), "from-b").unwrap();
    let build: [fn(&Path, ReadScope) -> ToolSpec; 2] = [tool, helper];
    for (round, build) in build.into_iter().enumerate() {
        let pipe = dir.join(format!("pipe-{round}"));
        make_pipe(&pipe);
        let pool = ForegroundReadOperations::new(2);
        let scope = |owner: &str, timeout: Duration, before_read| ReadScope {
            owner: Some(owner.to_owned()),
            pool: Some(pool.clone()),
            timeout: Some(timeout),
            before_read,
        };
        let long = Duration::from_secs(20);
        let stuck = build(&dir, scope("chat:a", Duration::from_millis(600), Some(open_pipe(&pipe))));
        assert_eq!(
            read(&stuck, "stalled.txt", None).unwrap_err(),
            ToolError::new("Timed out reading file after 1 seconds; the file did not open in time.")
        );
        // The same chat waits for its stuck read; another chat reads on.
        let again = build(&dir, scope("chat:a", long, None));
        assert_eq!(read(&again, "stalled.txt", None).unwrap_err().message, FOREGROUND_STALLED);
        let healthy = build(&other, scope("chat:b", long, None));
        assert_eq!(read(&healthy, "healthy.txt", None).unwrap(), "from-b");
        // Once the pipe opens, the stuck read ends and the chat reads again.
        drop(fs::OpenOptions::new().write(true).open(&pipe).unwrap());
        wait_for("the stuck read ended", || pool.active() == 0);
        assert_eq!(read(&again, "stalled.txt", None).unwrap(), "from-a");

        // Stop leaves a stuck read at once.
        let stop = AbortSignal::new();
        let stuck = build(&dir, scope("chat:a", long, Some(open_pipe(&pipe))));
        let (tx, rx) = mpsc::channel();
        let signal = stop.clone();
        std::thread::spawn(move || tx.send(read(&stuck, "stalled.txt", Some(&signal))));
        wait_for("the read started", || pool.active() == 1);
        stop.abort();
        assert!(rx.recv_timeout(Duration::from_secs(10)).unwrap().unwrap_err().aborted);
        assert_eq!(read(&again, "stalled.txt", None).unwrap_err().message, FOREGROUND_STALLED);
        drop(fs::OpenOptions::new().write(true).open(&pipe).unwrap());
        wait_for("the stopped read ended", || pool.active() == 0);
    }
}

/// Shares `a.png` of `root` with `reads`, counting what reached the chat.
fn share(root: &Path, shared: &Arc<AtomicUsize>, reads: ReadScope, signal: Option<&AbortSignal>) -> Result<(), String> {
    let count = Arc::clone(shared);
    let mut options = ShareImageOptions::new(
        root,
        Arc::new(move |_, _| {
            count.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }),
    );
    options.reads = reads;
    let call = ToolCall::new("share", json!({"path": "a.png"}));
    share_image_tool(options).call(&call, signal).map(drop).map_err(|error| error.message)
}

/// v0.75: share_image enforces timeout, Stop abort, background FD cleanup, and cross-owner fencing
/// without firing share side effects (the parent's half; the Bot's is in `bot_share_image_tool.rs`)
#[test]
fn a_stuck_image_ends_by_time_or_by_stop_shares_nothing_and_holds_up_only_its_owner() {
    use base64::Engine as _;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let png = base64::engine::general_purpose::STANDARD
        .decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==")
        .unwrap();
    fs::write(root.join("a.png"), png).unwrap();
    let pool = ForegroundReadOperations::new(2);
    let shared = Arc::new(AtomicUsize::new(0));
    let reads = |owner: &str, seconds: f64, before_read| ReadScope {
        owner: Some(owner.to_owned()),
        pool: Some(pool.clone()),
        timeout: Some(Duration::from_secs_f64(seconds)),
        before_read,
    };
    for stopped in [false, true] {
        shared.store(0, Ordering::SeqCst);
        let pipe = root.join(format!("pipe-{stopped}"));
        make_pipe(&pipe);
        if stopped {
            let signal = AbortSignal::new();
            let (scope, stop) = (reads("chat:a", 20.0, Some(open_pipe(&pipe))), signal.clone());
            std::thread::scope(|threads| {
                let call = threads.spawn(|| share(root, &shared, scope, Some(&signal)));
                wait_for("the read began", || pool.active() == 1);
                stop.abort();
                assert_eq!(call.join().unwrap().unwrap_err(), "Image sharing was cancelled.");
            });
        } else {
            assert_eq!(
                share(root, &shared, reads("chat:a", 0.6, Some(open_pipe(&pipe))), None).unwrap_err(),
                "Timed out reading image after 1 seconds; the file did not open in time."
            );
        }
        assert_eq!(share(root, &shared, reads("chat:a", 20.0, None), None).unwrap_err(), FOREGROUND_STALLED);
        assert_eq!(shared.load(Ordering::SeqCst), 0);
        share(root, &shared, reads("chat:b", 20.0, None), None).unwrap();
        // The pipe's reader is still waiting, so a writer can open it and end the read.
        drop(fs::OpenOptions::new().write(true).open(&pipe).unwrap());
        wait_for("the stuck read ended", || pool.active() == 0);
        share(root, &shared, reads("chat:a", 20.0, None), None).unwrap();
        assert_eq!(shared.load(Ordering::SeqCst), 2, "the late image was never shared");
    }
}
