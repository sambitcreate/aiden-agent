//! Parity tests for `main/services/local-speech-worker-host.test.ts`.
//! port-of: main/services/local-speech-worker-host.test.ts

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use aiden_voice::local_speech::catalog::{SpeechModelFamily, SpeechModelSpec, speech_model};
use aiden_voice::local_speech::worker_host::{
    ExitLatch, LoadedWorkerModel, LocalSpeechWorkerHost, SpeechWorkerTarget, SupervisedWorker, WorkerHostOptions,
    needs_fresh_worker, speech_language_key,
};

fn target(spec: &SpeechModelSpec, language: Option<&str>) -> SpeechWorkerTarget {
    SpeechWorkerTarget { model_id: spec.id.to_string(), family: spec.family, language: language.map(str::to_string) }
}

fn parakeet() -> &'static SpeechModelSpec {
    speech_model("parakeet-v3").unwrap()
}

fn canary() -> &'static SpeechModelSpec {
    speech_model("canary-180m-flash").unwrap()
}

fn sense_voice() -> &'static SpeechModelSpec {
    speech_model("sense-voice").unwrap()
}

type Log = Arc<Mutex<Vec<String>>>;

/// A stand-in for the worker process: it exits a few milliseconds after a kill, on its own thread
/// (as the TS fake's `setTimeout(exit, 5)`); a stubborn worker ignores its first kill.
struct FakeWorker {
    id: String,
    pid: Option<u32>,
    stubborn: bool,
    latch: Arc<ExitLatch>,
    log: Log,
}

impl FakeWorker {
    /// Simulates the worker dying (on its own, or from SIGKILL).
    fn crash(&self) {
        exit(&self.latch, &self.log, &self.id);
    }

    fn kills(&self) -> u64 {
        self.latch.kills()
    }
}

fn exit(latch: &ExitLatch, log: &Log, id: &str) {
    if latch.mark_exited() {
        log.lock().unwrap().push(format!("{id} exit"));
    }
}

impl SupervisedWorker for FakeWorker {
    fn id(&self) -> &str {
        &self.id
    }
    fn pid(&self) -> Option<u32> {
        self.pid
    }
    fn kill(&self) {
        let n = self.latch.record_kill();
        self.log.lock().unwrap().push(format!("{} kill", self.id));
        if !self.stubborn || n > 1 {
            let (latch, log, id) = (Arc::clone(&self.latch), Arc::clone(&self.log), self.id.clone());
            // The process exits later, on its own thread, as a killed child does.
            thread::spawn(move || {
                thread::yield_now();
                exit(&latch, &log, &id);
            });
        }
    }
    fn has_exited(&self) -> bool {
        self.latch.has_exited()
    }
    fn wait_exit(&self, timeout: Duration) -> bool {
        self.latch.wait_exit(timeout)
    }
}

/// A one-shot rendezvous: the hooked call says it entered, then waits for the test to release it.
#[derive(Default)]
struct Gate {
    state: Mutex<(bool, bool)>,
    cv: Condvar,
}

impl Gate {
    fn enter_and_wait(&self) {
        let mut guard = self.state.lock().unwrap();
        guard.0 = true;
        self.cv.notify_all();
        while !guard.1 {
            guard = self.cv.wait(guard).unwrap();
        }
    }
    fn wait_entered(&self) {
        let mut guard = self.state.lock().unwrap();
        while !guard.0 {
            guard = self.cv.wait(guard).unwrap();
        }
    }
    fn release(&self) {
        self.state.lock().unwrap().1 = true;
        self.cv.notify_all();
    }
}

#[derive(Default)]
struct Options {
    stubborn: Vec<usize>,
    pidless: Vec<usize>,
    exit_wait_ms: Option<u64>,
    /// Holds the first fork mid-flight (`holdNextFork`).
    hold_fork: Option<Arc<Gate>>,
    /// Holds the SIGKILL escalation (a wait for a stubborn worker still under way).
    hold_signal: Option<Arc<Gate>>,
}

struct Harness {
    host: Arc<LocalSpeechWorkerHost>,
    log: Log,
    spawned: Arc<Mutex<Vec<Arc<FakeWorker>>>>,
    signals: Arc<Mutex<Vec<(u32, String)>>>,
    unloads: Arc<AtomicUsize>,
}

impl Harness {
    fn spawned(&self, i: usize) -> Arc<FakeWorker> {
        Arc::clone(&self.spawned.lock().unwrap()[i])
    }
    fn spawn_count(&self) -> usize {
        self.spawned.lock().unwrap().len()
    }
    fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }
    fn at(&self, entry: &str) -> usize {
        self.log().iter().position(|x| x == entry).unwrap_or_else(|| panic!("{entry} not in {:?}", self.log()))
    }
    fn signals(&self) -> Vec<(u32, String)> {
        self.signals.lock().unwrap().clone()
    }
    /// The caller's load frame to the worker (`worker.load(...)`), as the fake records it.
    fn load(&self, worker: &Arc<dyn SupervisedWorker>) {
        self.log.lock().unwrap().push(format!("{} load", worker.id()));
    }
}

fn harness(options: Options) -> Harness {
    let log: Log = Arc::new(Mutex::new(Vec::new()));
    let spawned: Arc<Mutex<Vec<Arc<FakeWorker>>>> = Arc::new(Mutex::new(Vec::new()));
    let signals: Arc<Mutex<Vec<(u32, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let unloads = Arc::new(AtomicUsize::new(0));
    let Options { stubborn, pidless, exit_wait_ms, hold_fork, hold_signal } = options;

    let (log_fork, spawned_fork) = (Arc::clone(&log), Arc::clone(&spawned));
    let (log_unload, unloads_cb) = (Arc::clone(&log), Arc::clone(&unloads));
    let (signals_cb, spawned_sig, log_sig) = (Arc::clone(&signals), Arc::clone(&spawned), Arc::clone(&log));
    let forks = Arc::new(AtomicUsize::new(0));

    let host = Arc::new(LocalSpeechWorkerHost::new(WorkerHostOptions {
        fork: Arc::new(move || {
            if forks.fetch_add(1, Ordering::SeqCst) == 0
                && let Some(gate) = &hold_fork
            {
                gate.enter_and_wait();
            }
            let mut list = spawned_fork.lock().unwrap();
            let n = list.len() + 1;
            let id = format!("w{n}");
            let worker = Arc::new(FakeWorker {
                id: id.clone(),
                pid: if pidless.contains(&n) { None } else { Some(50_000 + n as u32) },
                stubborn: stubborn.contains(&n),
                latch: Arc::new(ExitLatch::new()),
                log: Arc::clone(&log_fork),
            });
            list.push(Arc::clone(&worker));
            log_fork.lock().unwrap().push(format!("{id} spawn"));
            Ok(worker as Arc<dyn SupervisedWorker>)
        }),
        on_unloaded: Arc::new(move || {
            unloads_cb.fetch_add(1, Ordering::SeqCst);
            log_unload.lock().unwrap().push("unloaded".to_string());
        }),
        exit_wait: Duration::from_millis(exit_wait_ms.unwrap_or(500)),
        signal_pid: Arc::new(move |pid, signal| {
            if let Some(gate) = &hold_signal {
                gate.enter_and_wait();
            }
            signals_cb.lock().unwrap().push((pid, signal.to_string()));
            let found = spawned_sig.lock().unwrap().iter().find(|w| w.pid == Some(pid)).cloned();
            let Some(worker) = found else { return Err("kill ESRCH".to_string()) };
            log_sig.lock().unwrap().push(format!("{} {signal}", worker.id));
            worker.crash();
            Ok(())
        }),
    }));
    Harness { host, log, spawned, signals, unloads }
}

/// ts: a fresh worker is needed only when a different model is loaded, or a SenseVoice language changes
#[test]
fn a_fresh_worker_is_needed_only_when_a_different_model_is_loaded_or_a_sense_voice_language_changes() {
    let parakeet = speech_model("parakeet-v3").unwrap();
    let canary = speech_model("canary-180m-flash").unwrap();
    let sense = speech_model("sense-voice").unwrap();

    assert!(!needs_fresh_worker(None, &target(parakeet, None)));
    assert!(!needs_fresh_worker(
        Some(&LoadedWorkerModel { model_id: parakeet.id.to_string(), language_key: None }),
        &target(parakeet, None),
    ));
    assert!(needs_fresh_worker(
        Some(&LoadedWorkerModel { model_id: parakeet.id.to_string(), language_key: None }),
        &target(canary, None),
    ));
    assert!(!needs_fresh_worker(
        Some(&LoadedWorkerModel { model_id: sense.id.to_string(), language_key: Some("en".into()) }),
        &target(sense, Some("en")),
    ));
    assert!(needs_fresh_worker(
        Some(&LoadedWorkerModel { model_id: sense.id.to_string(), language_key: Some("en".into()) }),
        &target(sense, Some("de")),
    ));
    assert!(!needs_fresh_worker(
        Some(&LoadedWorkerModel { model_id: sense.id.to_string(), language_key: Some("auto".into()) }),
        &target(sense, None),
    ));
    assert!(needs_fresh_worker(
        Some(&LoadedWorkerModel { model_id: sense.id.to_string(), language_key: Some("auto".into()) }),
        &target(sense, Some("en")),
    ));
    assert!(!needs_fresh_worker(
        Some(&LoadedWorkerModel { model_id: canary.id.to_string(), language_key: None }),
        &target(canary, Some("de")),
    ));
    assert_eq!(speech_language_key(SpeechModelFamily::SenseVoice, None).as_deref(), Some("auto"));
    assert_eq!(speech_language_key(SpeechModelFamily::NemoTransducer, Some("en")), None);
}

/// ts: switching models kills the old worker and waits for its exit before the new one loads
#[test]
fn switching_models_kills_the_old_worker_and_waits_for_its_exit_before_the_new_one_loads() {
    let h = harness(Options::default());
    let first = h.host.prepare(&target(parakeet(), None)).unwrap();
    h.load(&first);
    let second = h.host.prepare(&target(canary(), None)).unwrap();
    h.load(&second);

    assert_eq!(h.log(), ["w1 spawn", "w1 load", "w1 kill", "unloaded", "w1 exit", "w2 spawn", "w2 load"]);
    assert_eq!(h.spawn_count(), 2);
    assert_eq!(h.spawned(0).kills(), 1);
}

/// ts: an explicit release disposes the worker and waits for it to exit without sending a release frame
#[test]
fn an_explicit_release_disposes_the_worker_and_waits_for_it_to_exit_without_sending_a_release_frame() {
    let h = harness(Options::default());
    let worker = h.host.prepare(&target(parakeet(), None)).unwrap();
    h.load(&worker);

    h.host.retire();

    assert!(h.host.current().is_none());
    assert_eq!(h.spawned(0).kills(), 1);
    // The host has no frame channel of its own: the native model is reclaimed by process exit.
    assert!(h.log().contains(&"w1 exit".to_owned()), "retire returns only after the worker has exited");
    assert_eq!(h.unloads.load(Ordering::SeqCst), 1);
}

/// ts: the same model requested twice reuses one worker
#[test]
fn the_same_model_requested_twice_reuses_one_worker() {
    let h = harness(Options::default());
    let first = h.host.prepare(&target(parakeet(), None)).unwrap();
    let second = h.host.prepare(&target(parakeet(), None)).unwrap();
    assert!(Arc::ptr_eq(&first, &second));
    assert_eq!(h.spawn_count(), 1);
}

/// ts: a SenseVoice language change replaces the worker, and the same language keeps it
#[test]
fn a_sense_voice_language_change_replaces_the_worker_and_the_same_language_keeps_it() {
    let h = harness(Options::default());
    h.host.prepare(&target(sense_voice(), Some("en"))).unwrap();
    h.host.prepare(&target(sense_voice(), Some("en"))).unwrap();
    assert_eq!(h.spawn_count(), 1);

    h.host.prepare(&target(sense_voice(), Some("de"))).unwrap();
    assert_eq!(h.spawn_count(), 2);
    assert!(h.at("w1 exit") < h.at("w2 spawn"), "the old worker exits before the replacement forks");
}

/// ts: a worker that ignores its first kill is escalated to SIGKILL by pid before the replacement starts
#[test]
fn a_worker_that_ignores_its_first_kill_is_escalated_to_sigkill_by_pid_before_the_replacement_starts() {
    let h = harness(Options { stubborn: vec![1], exit_wait_ms: Some(20), ..Options::default() });
    h.host.prepare(&target(parakeet(), None)).unwrap();
    h.host.prepare(&target(canary(), None)).unwrap();

    assert_eq!(h.spawned(0).kills(), 1, "the first attempt is the ordinary kill");
    assert_eq!(h.signals(), [(50_001, "SIGKILL".to_owned())]);
    assert!(h.at("w1 SIGKILL") < h.at("w1 exit"));
    assert!(h.at("w1 exit") < h.at("w2 spawn"));
}

/// ts: a worker without a pid is killed again through its handle when SIGKILL cannot be sent
#[test]
fn a_worker_without_a_pid_is_killed_again_through_its_handle_when_sigkill_cannot_be_sent() {
    let h = harness(Options { stubborn: vec![1], pidless: vec![1], exit_wait_ms: Some(20), ..Options::default() });
    h.host.prepare(&target(parakeet(), None)).unwrap();
    h.host.prepare(&target(canary(), None)).unwrap();

    assert_eq!(h.spawned(0).kills(), 2);
    assert!(h.signals().is_empty());
}

/// ts: a worker that exits on the ordinary kill is never sent SIGKILL
#[test]
fn a_worker_that_exits_on_the_ordinary_kill_is_never_sent_sigkill() {
    let h = harness(Options::default());
    h.host.prepare(&target(parakeet(), None)).unwrap();
    h.host.prepare(&target(canary(), None)).unwrap();
    assert!(h.signals().is_empty());
}

/// ts: a load that fails still leaves the worker holding its model, so the next model retires it
#[test]
fn a_load_that_fails_still_leaves_the_worker_holding_its_model_so_the_next_model_retires_it() {
    // A failed load can leave the native recognizer partly built: the host marks the model held
    // as soon as the worker is prepared for it, before (and whatever happens to) the load.
    let h = harness(Options::default());
    h.host.prepare(&target(parakeet(), None)).unwrap();
    assert_eq!(h.host.held_model_id().as_deref(), Some(parakeet().id), "a model delete must still retire this worker");

    h.host.prepare(&target(canary(), None)).unwrap();
    assert_eq!(h.spawn_count(), 2);
    assert_eq!(h.spawned(0).kills(), 1);
}

/// ts: a worker that dies on its own drops the model so the next request reloads in a new worker
#[test]
fn a_worker_that_dies_on_its_own_drops_the_model_so_the_next_request_reloads_in_a_new_worker() {
    let h = harness(Options::default());
    h.host.prepare(&target(parakeet(), None)).unwrap();
    h.spawned(0).crash();

    assert!(h.host.current().is_none());
    assert_eq!(h.unloads.load(Ordering::SeqCst), 1);
    h.host.prepare(&target(parakeet(), None)).unwrap();
    assert_eq!(h.spawn_count(), 2);
}

/// ts: a worker disposed after a hang or cancel must exit, or be SIGKILLed, before the replacement forks
#[test]
fn a_worker_disposed_after_a_hang_or_cancel_must_exit_or_be_sigkilled_before_the_replacement_forks() {
    // A decode stuck in native code ignores the ordinary kill. The retry (or the next dictation)
    // must not fork a second model-holding worker beside it.
    let h = harness(Options { stubborn: vec![1], exit_wait_ms: Some(20), ..Options::default() });
    let hung = h.host.prepare(&target(parakeet(), None)).unwrap();

    h.host.dispose_if_current(&hung);
    assert!(h.host.current().is_none());
    h.host.prepare(&target(parakeet(), None)).unwrap();

    assert_eq!(h.signals(), [(50_001, "SIGKILL".to_owned())]);
    assert!(h.at("w1 exit") < h.at("w2 spawn"), "the replacement forks only after the old worker exited");
}

/// ts: a worker that finishes forking after the host was retired still exits before the next fork
#[test]
fn a_worker_that_finishes_forking_after_the_host_was_retired_still_exits_before_the_next_fork() {
    let fork = Arc::new(Gate::default());
    let h = harness(Options { hold_fork: Some(Arc::clone(&fork)), ..Options::default() });
    let host = Arc::clone(&h.host);
    let launching = thread::spawn(move || host.acquire());
    fork.wait_entered();
    h.host.shut_down();
    fork.release();
    let error = launching.join().unwrap().err().expect("the launch is replaced");
    assert!(error.contains("replaced"), "{error}");

    h.host.prepare(&target(parakeet(), None)).unwrap();
    assert!(h.log().contains(&"w1 kill".to_owned()), "the orphaned worker is killed");
    assert!(h.at("w1 exit") < h.at("w2 spawn"));
}

/// ts: a launch retired while an old worker is still exiting never forks
#[test]
fn a_launch_retired_while_an_old_worker_is_still_exiting_never_forks() {
    let signal = Arc::new(Gate::default());
    let h = harness(Options {
        stubborn: vec![1],
        exit_wait_ms: Some(20),
        hold_signal: Some(Arc::clone(&signal)),
        ..Options::default()
    });
    let stuck = h.host.prepare(&target(parakeet(), None)).unwrap();
    h.host.dispose_if_current(&stuck);
    // This launch waits for the stubborn worker; shutdown retires it before that wait ends.
    let host = Arc::clone(&h.host);
    let waiting = thread::spawn(move || host.acquire());
    signal.wait_entered();
    h.host.shut_down();
    signal.release();
    let error = waiting.join().unwrap().err().expect("the launch is replaced");
    assert!(error.contains("replaced"), "{error}");
    assert_eq!(h.spawn_count(), 1, "no worker is forked only to be killed");
    assert!(h.host.current().is_none());
}
